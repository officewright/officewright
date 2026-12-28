//! Legacy form fields in the translation into the layout IR (#826).

use officewright_layout::ir;

use super::layout::{contents, paragraphs, translate, work_of};
use super::text_box_layout::{inline, shape};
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

/// A field with `inner` in its result.
fn around(inner: &str) -> String {
    format!(
        r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText>QUOTE</w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r>{inner}<w:r><w:fldChar w:fldCharType="end"/></w:r>"#
    )
}

/// `inside` as the fallback of an alternative whose choice no reader knows.
fn fallback(inside: &str) -> String {
    format!(
        r#"<mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"><mc:Choice xmlns:none="urn:none" Requires="none"/><mc:Fallback>{inside}</mc:Fallback></mc:AlternateContent>"#
    )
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
        // A result that names no entry, and a value that is no index, count as missing.
        (both("3", "1"), three, "Bravo"),
        (both("3", "x"), three, "Alpha"),
        (both(" 2", "-1"), three, "Alpha"),
        // A default past the entries is an empty entry (MS-OI29500 2.1.516 a).
        (index("default", "3"), three, EN_SPACES),
        (both("-1", "7"), three, EN_SPACES),
        (both("1", "7"), three, "Bravo"),
        // The first of several counts, and what an alternative holds is read.
        (index("result", "1") + &index("result", "2"), three, "Bravo"),
        (
            index("default", "2") + &index("default", "1"),
            three,
            "Charlie",
        ),
        (fallback(&index("result", "1")), three, "Bravo"),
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
    assert_eq!(shown_with_report(&around(&field)).0, "ab");
    let hidden = form("FORMDROPDOWN", &data, Some(""), "<w:vanish/>");
    assert_eq!(shown_with_report(&hidden).0, "ab");
}

#[test]
fn a_form_field_inside_another_field_shows_no_stored_result() {
    // MS-OI29500 2.1.473 a and 2.1.474 a.
    let stored = text_run("Stored");
    let check_box = form("FORMCHECKBOX", "<w:checkBox/>", Some(&stored), "");
    let drop_down = form("FORMDROPDOWN", &list("", &["Alpha"]), Some(&stored), "");
    for field in [check_box, drop_down] {
        let inside = around(&(text_run("[") + &field + &text_run("]")));
        assert_eq!(
            shown_with_report(&inside),
            ("a[]b".to_owned(), Vec::new()),
            "{field}"
        );
    }
}

/// The text of `blocks`, those of table cells included.
fn text_of(blocks: &[ir::Block]) -> String {
    let mut text = String::new();
    for block in blocks {
        match block {
            ir::Block::Paragraph(paragraph) => text.push_str(&shown(paragraph.inlines())),
            ir::Block::Table(table) => {
                for cell in table.rows().iter().flat_map(ir::Row::cells) {
                    text.push_str(&text_of(cell.blocks()));
                }
            }
            other => panic!("neither a paragraph nor a table: {other:?}"),
        }
    }
    text
}

/// The text of a document with `body`, and the entries of the report.
fn text_with_report(body: &str) -> (String, Vec<String>) {
    let translation = translate(&open(body));
    let sections = translation.document().sections();
    let texts = sections
        .iter()
        .map(|section| text_of(section.blocks()))
        .collect();
    let report = translation.left_out();
    let entries = report.iter().map(|entry| entry.message().to_owned());
    (texts, entries.collect())
}

#[test]
fn a_field_of_earlier_paragraphs_counts_as_around_a_form_field() {
    let stored = text_run("Stored");
    let whole = around("SPLIT");
    let (begin, end) = whole.split_once("SPLIT").unwrap();
    let check_box = form("FORMCHECKBOX", "<w:checkBox/>", Some(&stored), "");
    let drop_down = |result| form("FORMDROPDOWN", &list("", &["Alpha"]), result, "");
    let table = |inside: &str| {
        format!(
            "<w:tbl><w:tblGrid><w:gridCol/></w:tblGrid><w:tr><w:tc>{inside}</w:tc></w:tr></w:tbl><w:p/>"
        )
    };
    for field in [check_box, drop_down(None), drop_down(Some(&stored))] {
        let inside = format!("<w:p>{}{field}{}</w:p>", text_run("["), text_run("]"));
        for inside in [inside.clone(), table(&inside)] {
            let body = format!("<w:p>{begin}</w:p>{inside}<w:p>{end}</w:p>");
            let (text, report) = text_with_report(&body);
            assert_eq!((text.as_str(), report), ("[]", vec![]), "{body}");
        }
    }
    // The field ends before the list, begins after it, never ends, or is in a deletion or
    // in another story: the list shows its entry.
    let list = format!("<w:p>{}</w:p>", drop_down(None));
    let deleted = begin.replace("<w:r>", r#"<w:del w:id="1" w:author="a"><w:r>"#);
    let deleted = deleted.replace("</w:r>", "</w:r></w:del>");
    for body in [
        format!("<w:p>{begin}</w:p><w:p>{end}</w:p>{list}"),
        format!("<w:p>{end}</w:p>{list}<w:p>{begin}</w:p><w:p>{end}</w:p>"),
        format!("<w:p>{begin}</w:p>{list}<w:p/>"),
        format!("<w:p>{begin}{}</w:p><w:p/>", drop_down(Some(&stored))),
        format!("<w:p>{deleted}</w:p>{list}<w:p>{end}</w:p>"),
    ] {
        let (text, report) = text_with_report(&body);
        assert_eq!((text.as_str(), report), ("Alpha", vec![]), "{body}");
    }
}

#[test]
fn a_field_of_a_note_or_a_text_box_is_around_the_form_fields_in_it() {
    let whole = around("SPLIT");
    let (begin, end) = whole.split_once("SPLIT").unwrap();
    let check_box = form("FORMCHECKBOX", "<w:checkBox/>", None, "");
    let inside = format!("<w:p>{begin}</w:p><w:p>{check_box}</w:p><w:p>{end}</w:p>");
    let alone = format!("<w:p>{check_box}</w:p>");
    for (blocks, expected) in [(inside, vec![]), (alone, vec![CHECK_BOXES])] {
        let notes = format!(
            r#"<w:footnotes xmlns:w="{W}"><w:footnote w:id="1">{blocks}</w:footnote></w:footnotes>"#
        );
        let in_note = with_parts(
            r#"<w:p><w:r><w:footnoteReference w:id="1"/></w:r></w:p>"#,
            &[("footnotes", "footnotes.xml", notes)],
        );
        let in_text_box = open(&format!("<w:p>{}</w:p>", inline(&shape("", &blocks, ""))));
        for document in [in_note, in_text_box] {
            let translation = translate(&document);
            let report = translation.left_out();
            let entries: Vec<&str> = report.iter().map(|entry| entry.message()).collect();
            assert_eq!(entries, expected, "{blocks}");
        }
    }
}

#[test]
fn what_stands_after_a_form_field_in_a_result_keeps_its_place() {
    // The text box reports the reference in it, with its place.
    let reference = r#"<w:p><w:r><w:footnoteReference w:id="1"/></w:r></w:p>"#;
    let boxed = inline(&shape("", reference, ""));
    let stored = form(
        "FORMCHECKBOX",
        "<w:checkBox/>",
        Some(&text_run("Stored")),
        "",
    );
    let three = text_run("1") + &text_run("2") + &text_run("3");
    let last = text_run("z") + &stored + &boxed;
    let mark = |kind: &str| format!(r#"<w:r><w:fldChar w:fldCharType="{kind}"/></w:r>"#);
    let in_instruction = format!(
        "{}{}{}{last}{}",
        mark("begin"),
        around(&(three.clone() + &stored)),
        mark("separate"),
        mark("end")
    );
    let body = [around(&three), around(&last), in_instruction].concat();
    let translation = translate(&open(&format!("<w:p>{body}</w:p>")));
    assert_eq!(shown(paragraphs(&translation)[0].inlines()), "123zz");
    let report = translation.left_out();
    let places: Vec<String> = report.iter().map(|entry| entry.to_string()).collect();
    let place = |field: usize| {
        format!(
            "sections[0].blocks[0].inlines[{field}].result[1].content.blocks[0].inlines: a reference to a footnote inside a text box is left out"
        )
    };
    assert_eq!(places, [place(1), place(2)]);
}

#[test]
fn a_form_field_in_an_instruction_gives_it_its_stored_result() {
    let mark = |kind: &str| format!(r#"<w:r><w:fldChar w:fldCharType="{kind}"/></w:r>"#);
    let code = |text: &str| format!("<w:r><w:instrText>{text}</w:instrText></w:r>");
    let stored = text_run("a");
    let list = form("FORMDROPDOWN", &list("", &["b"]), Some(&stored), "");
    let body = [
        mark("begin"),
        code(r#"HYPERLINK "https://example.com/"#),
        list,
        code("\""),
        mark("separate"),
        text_run("text"),
        mark("end"),
    ];
    let translation = translate(&open(&format!("<w:p>{}</w:p>", body.concat())));
    let field = &contents(&translation)[0][0];
    assert!(field.contains(r#"Uri("https://example.com/a")"#), "{field}");
}

#[test]
fn form_fields_nested_in_each_other_keep_their_marks_in_linear_time() {
    // Each check box holds text, a bookmark and the next one, and after it a link.
    let depth = 300;
    let work = |depth: usize| {
        let (mut before, mut after) = (String::new(), String::new());
        let whole = form("FORMCHECKBOX", "<w:checkBox/>", Some("SPLIT"), "");
        let (begin, end) = whole.split_once("SPLIT").unwrap();
        for at in 0..depth {
            let name = format!(r#"<w:bookmarkStart w:id="{at}" w:name="b{at}"/>"#);
            before = before + begin + &text_run("x") + &name;
            after += r#"<w:hyperlink w:anchor="b0"><w:r><w:t>y</w:t></w:r></w:hyperlink>"#;
            after += end;
        }
        let document = open(&format!("<w:p>{before}{after}</w:p>"));
        let (translation, work) = work_of(|work| work.inlines, || translate(&document));
        let paragraphs = paragraphs(&translation);
        let inlines = paragraphs[0].inlines();
        assert_eq!(shown(inlines), "");
        let count =
            |of: fn(&ir::Inline) -> bool| inlines.iter().filter(|inline| of(inline)).count();
        assert_eq!(
            count(|inline| matches!(inline, ir::Inline::Bookmark { .. })),
            depth
        );
        assert_eq!(
            count(|inline| matches!(inline, ir::Inline::LinkStart { .. })),
            depth
        );
        assert_eq!(count(|inline| matches!(inline, ir::Inline::LinkEnd)), depth);
        work
    };
    // For each check box two texts, a bookmark and the two marks of a link are added, the
    // texts taken out, and what is left handed over once.
    let steps = work(depth);
    assert!(steps <= 12 * depth, "{steps} steps");
}

#[test]
fn the_data_are_those_the_name_of_the_field_asks_for() {
    let drop_down = list("", &["Alpha"]);
    let both = format!("<w:checkBox/>{drop_down}");
    for data in [both, fallback(&drop_down)] {
        let field = form("FORMDROPDOWN", &data, None, "");
        assert_eq!(
            shown_with_report(&field),
            ("aAlphab".to_owned(), Vec::new()),
            "{data}"
        );
    }
}

#[test]
fn a_check_box_that_ends_in_the_next_paragraph_is_reported() {
    let field = form("FORMCHECKBOX", "<w:checkBox/>", Some("SPLIT"), "");
    let (open_field, end) = field.split_once("SPLIT").unwrap();
    let simple = format!(r#"<w:fldSimple w:instr="QUOTE">{open_field}</w:fldSimple>"#);
    // Inside the simple field Word draws no box.
    assert_eq!(shown_with_report(&simple), ("ab".to_owned(), Vec::new()));
    let body = format!("<w:p>{open_field}</w:p><w:p>{end}</w:p>");
    let translation = translate(&open(&body));
    let report = translation.left_out();
    let entries: Vec<&str> = report.iter().map(|entry| entry.message()).collect();
    assert_eq!(entries, [CHECK_BOXES]);
    // So is one whose separator is there too, but not one in a field that ends there as well.
    let (begin, rest) = field
        .split_once(r#"<w:r><w:rPr></w:rPr><w:fldChar w:fldCharType="separate">"#)
        .unwrap();
    let rest = rest.replace("SPLIT", "");
    let apart =
        format!(r#"<w:p>{begin}</w:p><w:p><w:r><w:fldChar w:fldCharType="separate">{rest}</w:p>"#);
    assert_eq!(text_with_report(&apart).1, [CHECK_BOXES]);
    let outer = around("SPLIT");
    let (outer_begin, outer_end) = outer.split_once("SPLIT").unwrap();
    for (begin, rest) in [(open_field, end), (begin, "")] {
        let body =
            format!("<w:p>{outer_begin}{begin}</w:p><w:p>{rest}{outer_end}{outer_end}</w:p>");
        assert_eq!(text_with_report(&body).1, Vec::<String>::new(), "{body}");
    }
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
fn a_stored_result_gives_the_entry_no_style_and_does_not_hide_it() {
    let data = list("", &["Alpha"]);
    let stored = r"<w:r><w:rPr><w:b/><w:vanish/></w:rPr><w:t>Stored</w:t></w:r>";
    let field = form("FORMDROPDOWN", &data, Some(stored), "<w:i/>");
    let translation = translate(&open(&format!("<w:p>{field}</w:p>")));
    let [ir::Inline::Text { text, style, .. }] = paragraphs(&translation)[0].inlines() else {
        panic!("one text");
    };
    let style = translation.document().run_style(*style).unwrap();
    assert_eq!(&**text, "Alpha");
    assert!(style.italic() && !style.bold());
}

#[test]
fn formatting_that_an_entry_loses_is_reported() {
    let border = r#"<w:shadow/><w:bdr w:val="single" w:sz="4" w:space="0" w:color="auto"/>"#;
    let text = format!("<w:r><w:rPr>{border}</w:rPr><w:t>Alpha</w:t></w:r>");
    let (_, expected) = shown_with_report(&text);
    assert!(!expected.is_empty());
    let field = form("FORMDROPDOWN", &list("", &["Alpha"]), None, border);
    assert_eq!(shown_with_report(&field), ("aAlphab".to_owned(), expected));
    // Not of an entry that is not drawn: inside another field, of a field of another name,
    // of an entry without text, and in the instruction of a field that never ends.
    let list = |name, entry| form(name, &list("", &[entry]), None, border);
    let in_instruction = format!(
        r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r>{}"#,
        list("FORMDROPDOWN", "Alpha")
    );
    for (field, text) in [
        (
            around(&(text_run("q") + &list("FORMDROPDOWN", "Alpha"))),
            "aqb",
        ),
        (list("FORMTEXT", "Alpha"), "ab"),
        (list("FORMDROPDOWN", ""), "ab"),
        (in_instruction, "a"),
    ] {
        assert_eq!(
            shown_with_report(&field),
            (text.to_owned(), Vec::new()),
            "{field}"
        );
    }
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
    // Nor is one there when that field never ends.
    let endless = format!(
        r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r>{}"#,
        field(Some(""), "")
    );
    let split = field(Some("SPLIT"), "");
    let open_there = endless.replace(&field(Some(""), ""), split.split_once("SPLIT").unwrap().0);
    for (boxes, text) in [
        (hidden, "ab"),
        (inside, "ab"),
        (endless, "a"),
        (open_there, "a"),
    ] {
        assert_eq!(shown_with_report(&boxes), (text.to_owned(), Vec::new()));
    }
}
