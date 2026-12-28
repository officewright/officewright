//! Legacy form fields in the translation into the layout IR (#826).

use officewright_layout::ir;

use super::layout::{paragraphs, translate};
use super::*;

const CHECK_BOXES: &str = "check boxes of legacy forms (FORMCHECKBOX) are not drawn, here and wherever else the document has them";

const EN_SPACES: &str = "\u{2002}\u{2002}\u{2002}\u{2002}\u{2002}";

fn text_run(text: &str) -> String {
    format!(r#"<w:r><w:t xml:space="preserve">{text}</w:t></w:r>"#)
}

/// A complex field with form field data `data`, and between its separator and its end
/// `result`, if it has a separator. `r_pr` formats its marks.
fn form(instruction: &str, data: &str, result: Option<&str>, r_pr: &str) -> String {
    let mark = |kind: &str, inside: &str| {
        format!(
            r#"<w:r><w:rPr>{r_pr}</w:rPr><w:fldChar w:fldCharType="{kind}">{inside}</w:fldChar></w:r>"#
        )
    };
    let result = result.map_or_else(String::new, |result| mark("separate", "") + result);
    format!(
        r#"{}<w:r><w:instrText xml:space="preserve"> {instruction} </w:instrText></w:r>{result}{}"#,
        mark("begin", &format!("<w:ffData>{data}</w:ffData>")),
        mark("end", "")
    )
}

fn list(inside: &str, entries: &[&str]) -> String {
    let entries: String = entries
        .iter()
        .map(|entry| format!(r#"<w:listEntry w:val="{entry}"/>"#))
        .collect();
    format!("<w:ddList>{inside}{entries}</w:ddList>")
}

/// The text of `inlines`, with the results of fields.
fn shown(inlines: &[ir::Inline]) -> String {
    let mut text = String::new();
    for inline in inlines {
        match inline {
            ir::Inline::Text { text: piece, .. } => text.push_str(piece),
            ir::Inline::Field(field) => text.push_str(&shown(field.result())),
            _ => {}
        }
    }
    text
}

/// What a paragraph with `field` between "a" and "b" shows, and the entries of the report.
fn shown_with_report(field: &str) -> (String, Vec<String>) {
    let body = format!("<w:p>{}{field}{}</w:p>", text_run("a"), text_run("b"));
    let translation = translate(&open(&body));
    let report = translation.left_out();
    let entries = report.iter().map(|entry| entry.message().to_owned());
    (
        shown(paragraphs(&translation)[0].inlines()),
        entries.collect(),
    )
}

#[test]
fn a_drop_down_list_shows_its_chosen_entry() {
    let three = &["Alpha", "Bravo", "Charlie"][..];
    let index = |name: &str, value: &str| format!(r#"<w:{name} w:val="{value}"/>"#);
    let both = |result, default| index("result", result) + &index("default", default);
    let many: Vec<String> = (0..30).map(|n| format!("e{n}")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    for (inside, entries, expected) in [
        // `word-rules/E-form-fields.docx`, cases 28 to 38.
        (String::new(), three, "Alpha"),
        (index("result", "1"), three, "Bravo"),
        (index("default", "2"), three, "Charlie"),
        (both("0", "1"), three, "Alpha"),
        (both("2", "1"), three, "Charlie"),
        // An index of no entry, or no index at all, counts as missing.
        (both("3", "1"), three, "Bravo"),
        (both("-1", "7"), three, "Alpha"),
        (both(" 2", "x"), three, "Alpha"),
        (String::new(), &[], EN_SPACES),
        (index("result", "1"), &["Alpha", ""], ""),
        // Word reads 25 entries.
        (index("result", "24"), &many, "e24"),
        (index("result", "25"), &many, "e0"),
    ] {
        let data = list(&inside, entries);
        for result in [None, Some(""), Some(&*text_run("Stored"))] {
            let field = form("FORMDROPDOWN", &data, result, "");
            let (text, report) = shown_with_report(&field);
            assert_eq!(text, format!("a{expected}b"), "{data} {result:?}");
            assert!(report.is_empty(), "{data}: {report:?}");
        }
    }
}

#[test]
fn only_a_field_with_the_name_and_the_data_of_a_drop_down_list_shows_an_entry() {
    let data = list(r#"<w:result w:val="1"/>"#, &["Alpha", "Bravo"]);
    let field = |instruction, result: &str| form(instruction, &data, Some(result), "");
    // A bookmark in the result shows nothing, and stays before the entry.
    let bookmark = r#"<w:bookmarkStart w:id="0" w:name="Choice"/><w:bookmarkEnd w:id="0"/>"#;
    let link = r#"<w:hyperlink w:anchor="Choice"><w:r><w:t>to</w:t></w:r></w:hyperlink>"#;
    let marked = field("formdropdown", bookmark) + link;
    let body = format!("<w:p>{marked}</w:p>");
    let translation = translate(&open(&body));
    let inlines = paragraphs(&translation)[0].inlines();
    assert!(matches!(
        &inlines[..2],
        [ir::Inline::Bookmark { .. }, ir::Inline::Text { text, .. }] if text == "Bravo"
    ));
    // The data of a field of another name are not read, and a field without data shows the
    // result the document stores.
    let stored = text_run("Stored");
    assert_eq!(shown_with_report(&field("FORMTEXT", &stored)).0, "aStoredb");
    assert_eq!(
        shown_with_report(&form("FORMDROPDOWN", "", Some(&stored), "")).0,
        "aStoredb"
    );
}

#[test]
fn a_drop_down_list_shows_no_entry_inside_another_field_or_a_hidden_run() {
    let data = list("", &["Alpha"]);
    let field = form("FORMDROPDOWN", &data, Some(""), "");
    let around = |inner: &str| {
        format!(
            r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText>QUOTE</w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r>{inner}<w:r><w:fldChar w:fldCharType="end"/></w:r>"#
        )
    };
    assert_eq!(shown_with_report(&around(&field)).0, "ab");
    let hidden = form("FORMDROPDOWN", &data, Some(""), "<w:vanish/>");
    assert_eq!(shown_with_report(&hidden).0, "ab");
}

#[test]
fn a_form_field_that_ends_in_the_next_paragraph_keeps_its_result_there() {
    let data = list("", &["Alpha"]);
    let field = form("FORMDROPDOWN", &data, Some("SPLIT"), "");
    let body = format!("<w:p>{field}</w:p>")
        .replace("SPLIT", &format!("</w:p><w:p>{}", text_run("Stored")));
    let translation = translate(&open(&body));
    let texts: Vec<String> = paragraphs(&translation)
        .iter()
        .map(|paragraph| shown(paragraph.inlines()))
        .collect();
    assert_eq!(texts, ["", "Stored"]);
}

#[test]
fn the_entry_has_the_style_of_the_field() {
    let data = list("", &["Alpha"]);
    let field = form("FORMDROPDOWN", &data, None, "<w:b/>");
    let translation = translate(&open(&format!("<w:p>{field}</w:p>")));
    let [ir::Inline::Text { style, .. }] = paragraphs(&translation)[0].inlines() else {
        panic!("one text");
    };
    assert!(translation.document().run_style(*style).unwrap().bold());
}

#[test]
fn a_check_box_shows_no_text_and_is_reported_as_not_drawn_once() {
    let data = r#"<w:checkBox><w:sizeAuto/><w:default w:val="1"/></w:checkBox>"#;
    let stored = text_run("Stored");
    let field = |result, r_pr| form("FORMCHECKBOX", data, result, r_pr);
    for boxes in [
        field(None, ""),
        field(Some(""), ""),
        field(Some(""), "") + &field(None, ""),
        // `word-rules/E-form-fields.docx`, cases 22 and 23.
        field(Some(&stored), ""),
    ] {
        let (text, report) = shown_with_report(&boxes);
        assert_eq!(
            (text.as_str(), report),
            ("ab", vec![CHECK_BOXES.to_owned()])
        );
    }
    // One of a hidden run shows nothing in Word either, and one in the instruction of
    // another field is part of it.
    let hidden = field(Some(""), "<w:vanish/>");
    let inside = format!(
        r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r>{}<w:r><w:fldChar w:fldCharType="end"/></w:r>"#,
        field(Some(""), "")
    );
    for boxes in [hidden, inside] {
        assert_eq!(shown_with_report(&boxes), ("ab".to_owned(), Vec::new()));
    }
}
