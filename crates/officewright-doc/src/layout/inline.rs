//! The content of a paragraph as IR inlines: text, tabs, breaks, symbols and fields.
//!
//! Containers (hyperlinks, content controls, revisions, simple fields) are walked with a
//! stack, never recursively. Revisions are taken as accepted: insertions and content
//! moved here are kept, deletions and content moved away are left out. Hyperlinks and
//! `HYPERLINK` fields become the IR's link marks around their content, and the bookmark
//! Word keeps of each name a bookmark mark.

use std::sync::Arc;

use officewright_layout::ReportKind;
use officewright_layout::ir;

use super::{Once, Translator, is_marker, links};
use crate::model::properties::{Color, TextFill};
use crate::model::{
    BreakClear, BreakKind, CharacterFormat, ColorValue, FieldCharKind, FieldInstruction,
    FieldToken, HyperlinkField, Inline, Paragraph, RevisionKind, Run, RunContent,
};
use crate::model::{Detail, FormKind};

/// The longest part of a field's instruction read: far more than the name and switches
/// of any field the layout computes, and for a `HYPERLINK` field room for the longest
/// link target a PDF holds (32,767 bytes) with the field's name, quotes and switches.
const MAX_INSTRUCTION: usize = 33 << 10;

/// What ends with the content of a container on the stack.
#[derive(Clone, Copy)]
enum Close {
    /// Nothing.
    Nothing,
    /// A simple field, with any field begun inside it that did not end there: how many
    /// fields were open before it.
    Fields(usize),
    /// A link.
    Link,
}

impl<'a> Translator<'a> {
    /// The inlines of a paragraph. `mark` is the style of its mark, which a simple field
    /// takes until its result gives it one.
    pub(super) fn inlines(
        &mut self,
        paragraph: Paragraph<'a>,
        mark: ir::RunStyleId,
    ) -> Vec<ir::Inline> {
        let mut content = Content::default();
        // The bookmarks met before the paragraph, among blocks or in a table, start here.
        for name in std::mem::take(&mut self.pending_bookmarks) {
            content.push(ir::Inline::bookmark(name));
        }
        // Each open container, and what ends with its content.
        let mut stack: Vec<(Box<dyn Iterator<Item = Inline<'a>> + 'a>, Close)> =
            vec![(Box::new(paragraph.inlines()), Close::Nothing)];
        while let Some((top, _)) = stack.last_mut() {
            let Some(inline) = top.next() else {
                match stack.pop() {
                    Some((_, Close::Fields(open))) => {
                        while content.fields.len() > open {
                            self.end_field(&mut content);
                        }
                    }
                    Some((_, Close::Link)) => content.push(ir::Inline::link_end()),
                    _ => {}
                }
                continue;
            };
            match inline {
                Inline::Run(run) => self.run(run, &mut content),
                Inline::Hyperlink(link) => {
                    let close = match self.link_target(link) {
                        Some(target) => {
                            content.push(links::link_start(&target));
                            Close::Link
                        }
                        None => Close::Nothing,
                    };
                    stack.push((Box::new(link.inlines()), close));
                }
                Inline::ContentControl(control) => {
                    stack.push((Box::new(control.inlines()), Close::Nothing));
                }
                Inline::Revision(revision) => match revision.kind() {
                    RevisionKind::Insertion | RevisionKind::MoveTo => {
                        stack.push((Box::new(revision.inlines()), Close::Nothing));
                    }
                    RevisionKind::Deletion | RevisionKind::MoveFrom => {}
                },
                Inline::SimpleField(field) => {
                    let open = content.fields.len();
                    content.begin(mark, Vec::new());
                    content.instruction(field.instruction());
                    self.separate(&mut content);
                    stack.push((Box::new(field.inlines()), Close::Fields(open)));
                }
                Inline::BookmarkStart(start) => {
                    if let Some(name) = self.kept_bookmark(start) {
                        content.push(ir::Inline::bookmark(name));
                    }
                }
                Inline::BookmarkEnd(_) => {}
                Inline::Other(other) => match other.local_name() {
                    "oMath" | "oMathPara" => {
                        self.leave_out(ReportKind::FeatureUnsupported, || {
                            "an equation is left out".into()
                        });
                    }
                    name if is_marker(name) => {}
                    name => {
                        let name = name.to_owned();
                        self.leave_out(ReportKind::FeatureUnsupported, || {
                            format!("an inline {name} element is left out")
                        });
                    }
                },
            }
        }
        let (inlines, ended) = content.finish();
        self.report_check_box(ended);
        inlines
    }

    /// The content of one run.
    fn run(&mut self, run: Run<'a>, content: &mut Content) {
        let format = self.formats.run(run);
        let style = self.run_style(&format);
        // Whether the run shows text, which its features would change, and whether it
        // holds a tab or a picture in the line, which a border around it would surround.
        let (mut shows, mut boxed) = (false, false);
        // Whether a picture or an object is in the line, which the IR places on the baseline.
        let mut in_line_object = false;
        for (item, detail) in run.content_with_details() {
            let custom_mark = matches!(detail, Detail::CustomMark);
            match item {
                RunContent::Text(text) => {
                    shows = true;
                    content.text(text, style);
                }
                // Tracked changes are taken as accepted, and comments are left out, as
                // Word's PDF of the document without markup shows them (the references are
                // exported with ExportAsFixedFormat's Item 0, wdExportDocumentContent), so
                // neither is listed (#303).
                RunContent::DeletedText(_) | RunContent::DeletedFieldCode(_) => {}
                RunContent::FieldCode(text) => content.instruction(text),
                RunContent::Tab => {
                    boxed = true;
                    content.push(ir::Inline::tab(style));
                }
                RunContent::Break(brk) => content.push(match brk.kind() {
                    BreakKind::Line => ir::Inline::line_break(clear(brk.clear()), style),
                    BreakKind::Page => ir::Inline::page_break(style),
                    BreakKind::Column => ir::Inline::column_break(style),
                }),
                RunContent::CarriageReturn => {
                    content.push(ir::Inline::line_break(ir::BreakClear::None, style));
                }
                RunContent::Symbol { font, char } => {
                    shows = true;
                    // w:sym writes four hexadecimal digits.
                    let Ok(code) = u16::try_from(u32::from(char)) else {
                        self.leave_out(ReportKind::FeatureUnsupported, || {
                            format!("a symbol beyond U+FFFF ({:X}) is left out", u32::from(char))
                        });
                        continue;
                    };
                    let font = self.font_name(font.unwrap_or(format.fonts().ascii()));
                    content.push(ir::Inline::symbol(font, code, style));
                }
                RunContent::FieldChar(FieldCharKind::Begin) => {
                    // A hidden form field shows nothing, whatever its data.
                    let forms = match detail {
                        Detail::FormField(field) if !format.hidden() => field.kinds(),
                        _ => Vec::new(),
                    };
                    // The entry of a drop-down list is drawn in the format of this mark.
                    shows |= forms
                        .iter()
                        .any(|form| matches!(form, FormKind::DropDown(_)));
                    content.begin(style, forms);
                }
                RunContent::FieldChar(FieldCharKind::Separate) => self.separate(content),
                RunContent::FieldChar(FieldCharKind::End) => self.end_field(content),
                RunContent::NoBreakHyphen => {
                    shows = true;
                    content.push(ir::Inline::no_break_hyphen(style));
                }
                RunContent::SoftHyphen => content.push(ir::Inline::soft_hyphen(style)),
                RunContent::FootnoteReference(id) => {
                    if let Some(note) = self.note_reference(false, id) {
                        shows = true;
                        content.push(ir::Inline::note_reference(note, custom_mark, style));
                    }
                }
                RunContent::EndnoteReference(id) => {
                    if let Some(note) = self.note_reference(true, id) {
                        shows = true;
                        content.push(ir::Inline::note_reference(note, custom_mark, style));
                    }
                }
                RunContent::NoteNumber => {
                    shows = true;
                    content.push(ir::Inline::note_number(style));
                }
                RunContent::Separator => content.push(ir::Inline::separator(style)),
                RunContent::ContinuationSeparator => {
                    content.push(ir::Inline::continuation_separator(style));
                }
                // An object in a field's instruction shows nothing, so it is not translated:
                // a text box's content would list what it leaves out. Nor is one of a hidden
                // run: Word's reference of `word-rules/E-hidden-pictures.docx` draws no picture
                // of a hidden run, DrawingML or VML, in the line or floating, and gives it no
                // room (#447). An embedded object shows a VML picture, left out alike.
                RunContent::Drawing(_) | RunContent::VmlDrawing(_) | RunContent::Object(_)
                    if format.hidden() => {}
                RunContent::Drawing(drawing) => {
                    let Some(place) = content.place() else {
                        continue;
                    };
                    if let Some(object) = self.drawing(drawing, place) {
                        boxed |= drawing.is_inline();
                        in_line_object |= drawing.is_inline();
                        content.push(in_run(object, style));
                    }
                }
                RunContent::VmlDrawing(drawing) => {
                    let Some(place) = content.place() else {
                        continue;
                    };
                    if let Some(object) = self.vml_drawing(drawing, place) {
                        boxed |= matches!(object, ir::Inline::Object(_));
                        in_line_object |= matches!(object, ir::Inline::Object(_));
                        content.push(in_run(object, style));
                    }
                }
                RunContent::Object(embedded) => {
                    if content.place().is_none() {
                        continue;
                    }
                    if let Some(object) = self.embedded_object(embedded) {
                        boxed |= matches!(object, ir::Inline::Object(_));
                        in_line_object |= matches!(object, ir::Inline::Object(_));
                        content.push(in_run(object, style));
                    }
                }
                RunContent::CommentReference(_) | RunContent::LastRenderedPageBreak => {}
                // The legacy page number: a PAGE field (ECMA-376 Part 1, §17.3.3.22).
                RunContent::Other(other) if other.local_name() == "pgNum" => {
                    if content.fields.is_empty() {
                        shows = true;
                        content.push(ir::Inline::Field(ir::Field::new(
                            ir::FieldKind::Page,
                            style,
                        )));
                    } else {
                        // The IR holds no field inside another's result, and the page
                        // number has no result to stand for it.
                        self.leave_out(ReportKind::FeatureUnsupported, || {
                            "a page number (w:pgNum) inside a field is left out".into()
                        });
                    }
                }
                RunContent::Other(other) => {
                    let message = match other.local_name() {
                        "ptab" => "an absolute position tab is left out",
                        name if is_marker(name) => continue,
                        _ => "an element in a run is left out",
                    };
                    let name = other.local_name().to_owned();
                    self.leave_out(ReportKind::FeatureUnsupported, || {
                        format!("{message} (w:{name})")
                    });
                }
            }
        }
        if !format.hidden() && (shows || boxed) {
            self.report_run_features(&format, shows);
        }
        // The IR places an object in the line on the baseline: a raise or a lowering of its
        // run, which Word gives an equation's preview to set it on the line of text, has
        // no place there (#446). A tab is raised with its run's style, as text is.
        if in_line_object && format.position().0 != 0.0 {
            self.report_once(
                Once::RaisedObject,
                "a picture or an object in the line of a raised or lowered run (w:position) is drawn on the baseline, here and wherever else the document has one",
            );
        }
    }

    /// A field's end.
    fn end_field(&mut self, content: &mut Content) {
        let ended = content.end();
        self.report_check_box(ended);
    }

    /// Reports the check box that a field was, if it was one: Word draws the box.
    fn report_check_box(&mut self, ended: Ended) {
        if ended == Ended::CheckBox {
            self.report_once(
                Once::FormCheckBox,
                "check boxes of legacy forms (FORMCHECKBOX) are not drawn, here and wherever else the document has them",
            );
        }
    }

    /// A field's separator: its result starts, as a link for a `HYPERLINK` field.
    fn separate(&mut self, content: &mut Content) {
        match content.separate() {
            Separated::Link(link) => {
                if let Some(target) = self.field_link_target(&link) {
                    content.start_link(&target);
                }
            }
            Separated::CutLink => self.report_once(
                Once::LongLinkField,
                "a HYPERLINK field whose instruction is longer than 33 KiB is shown without its link, here and wherever else the document has one",
            ),
            Separated::Other => {}
        }
    }

    /// Lists the features of a run's formatting that the IR's run style has no place
    /// for, so that the PDF shows the run without them (#303). Only a run that is not
    /// hidden counts, and one that `shows` text for the features of its glyphs: a hidden
    /// run, or one that holds only a field's instruction, shows nothing they could
    /// change. A border surrounds a tab or a picture in the line too.
    pub(super) fn report_run_features(&mut self, format: &CharacterFormat, shows: bool) {
        if format.border {
            self.report_once(
                Once::RunBorder,
                "borders around text (w:bdr) are not drawn, here and wherever else the document has them",
            );
        }
        if !shows {
            return;
        }
        let effects = &format.text_effects;
        let choices = &format.font_choices;
        // A fill of one colour changes nothing when it is the text's own.
        let fill_changes = match effects.fill {
            None => false,
            Some(TextFill::Solid(red, green, blue)) => {
                format.color() != ColorValue::Rgb(red, green, blue)
            }
            // One the theme does not resolve, without a theme part, counts as a change.
            Some(TextFill::Scheme(theme)) => {
                let theme = Color {
                    theme: Some(theme),
                    ..Color::default()
                };
                let filled = self.document.resolve_color(&theme);
                filled == ColorValue::Auto || format.color() != filled
            }
            Some(TextFill::Other) => true,
        };
        for (on, once, message) in [
            (
                format.emboss(),
                Once::Emboss,
                "embossed text (w:emboss) is drawn plain, here and wherever else the document has it",
            ),
            (
                format.imprint(),
                Once::Imprint,
                "engraved text (w:imprint) is drawn plain, here and wherever else the document has it",
            ),
            (
                format.outline(),
                Once::Outline,
                "outlined text (w:outline) is drawn plain, here and wherever else the document has it",
            ),
            (
                format.shadow(),
                Once::Shadow,
                "shadowed text (w:shadow) is drawn without its shadow, here and wherever else the document has it",
            ),
            (
                format.emphasis_mark,
                Once::EmphasisMark,
                "emphasis marks (w:em) are not drawn, here and wherever else the document has them",
            ),
            (
                effects.glow == Some(true),
                Once::Glow,
                "glowing text (w14:glow) is drawn without its glow, here and wherever else the document has it",
            ),
            (
                effects.shadow == Some(true),
                Once::TextShadow,
                "text with a shadow effect (w14:shadow) is drawn without its shadow, here and wherever else the document has it",
            ),
            (
                effects.reflection == Some(true),
                Once::Reflection,
                "a reflection of text (w14:reflection) is not drawn, here and wherever else the document has one",
            ),
            (
                effects.outline == Some(true),
                Once::TextOutline,
                "an outline of text (w14:textOutline) is not drawn, here and wherever else the document has one",
            ),
            (
                fill_changes,
                Once::TextFill,
                "a fill of text (w14:textFill) is not applied, so the text is drawn in its colour, here and wherever else the document has one",
            ),
            (
                effects.turned == Some(true) || effects.depth == Some(true),
                Once::Text3d,
                "3-D text (w14:scene3d, w14:props3d) is drawn flat, here and wherever else the document has it",
            ),
            // Word applies the font's features only with enableOpenTypeFeatures on, as it
            // does ligatures.
            (
                self.open_type_features && choices.number_form == Some(true),
                Once::NumberForm,
                "lining or old-style figures (w14:numForm) are drawn in the font's default form, here and wherever else the document asks for them",
            ),
            (
                self.open_type_features && choices.number_spacing == Some(true),
                Once::NumberSpacing,
                "proportional or tabular figures (w14:numSpacing) are drawn in the font's default spacing, here and wherever else the document asks for them",
            ),
            (
                self.open_type_features && choices.stylistic_sets == Some(true),
                Once::StylisticSets,
                "stylistic sets (w14:stylisticSets) are not applied, here and wherever else the document has them",
            ),
        ] {
            if on {
                self.report_once(once, message);
            }
        }
    }
}

fn clear(clear: BreakClear) -> ir::BreakClear {
    match clear {
        BreakClear::None => ir::BreakClear::None,
        BreakClear::Left => ir::BreakClear::Left,
        BreakClear::Right => ir::BreakClear::Right,
        BreakClear::All => ir::BreakClear::All,
    }
}

/// The inlines of a paragraph as they are read, with the complex fields open around
/// them. Fields nest; the IR holds no field in the result of another, so the result of
/// an inner field becomes part of the outer one's. The results of the open fields share
/// one list, each from where it starts, so an inner field's result is never moved: every
/// inline is added once, however deep the fields nest.
#[derive(Default)]
struct Content {
    out: Vec<ir::Inline>,
    results: Vec<ir::Inline>,
    fields: Vec<Frame>,
    /// The places in `fields` of the fields between their beginning and their separator.
    instructions: Vec<usize>,
    /// The places in `fields` of the results with no inline that has a style yet.
    unstyled: Vec<usize>,
}

/// A field being read.
enum Frame {
    /// Between its beginning and its separator: its instruction, whether it was cut at
    /// [`MAX_INSTRUCTION`], the style it began in, and the form fields it has data for.
    Instruction {
        text: String,
        cut: bool,
        style: ir::RunStyleId,
        forms: Vec<FormKind>,
    },
    /// Its result, from `start` in [`Content::results`], the style of a value the layout
    /// computes: that of the result's first inline that has one, else the one it began
    /// in, whether the result is a link, which ends with it, and the form field it is,
    /// which keeps the style it began in.
    Result {
        kind: ir::FieldKind,
        format: Option<ir::NumberFormat>,
        case: ir::FieldCase,
        start: usize,
        style: ir::RunStyleId,
        link: bool,
        form: Option<FormKind>,
    },
}

/// What Word shows for the drop-down list of a form without entries: five en spaces, as wide
/// as an empty text input (`word-rules/E-form-fields.docx`, cases 38, 39 and 43). That the
/// empty entry of a list whose default is past its entries is as wide is a hypothesis.
const EMPTY_ENTRY: &str = "\u{2002}\u{2002}\u{2002}\u{2002}\u{2002}";

/// What a field was that has ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ended {
    /// A check box of a form, outside any other field. Word draws the box itself, which the
    /// IR has no place for.
    CheckBox,
    /// Another field, or a stray end.
    Other,
}

/// The first of `forms` that is the field `instruction` names. Word writes the data of that
/// field alone; that it reads the data of no other is a hypothesis until a Word render.
fn form_named(instruction: &FieldInstruction, forms: Vec<FormKind>) -> Option<FormKind> {
    forms.into_iter().find(|form| {
        instruction.name().eq_ignore_ascii_case(match form {
            FormKind::CheckBox => "FORMCHECKBOX",
            FormKind::DropDown(_) => "FORMDROPDOWN",
        })
    })
}

/// What a field's separator showed of its instruction.
enum Separated {
    /// A `HYPERLINK` field.
    Link(HyperlinkField),
    /// A `HYPERLINK` field whose instruction was cut, so that its target is not known.
    CutLink,
    /// Another field, or a stray separator.
    Other,
}

/// `object` in a run of `style`, which an object in the line takes its line's least height
/// from; a floating one takes no room in a line.
fn in_run(object: ir::Inline, style: ir::RunStyleId) -> ir::Inline {
    match object {
        ir::Inline::Object(object) => object.with_style(Some(style)).into(),
        floating => floating,
    }
}

/// Where an inline goes among the inlines of its paragraph: at `index` of them, or, with
/// `in_result`, at that index of the result of the field at `index`.
#[derive(Clone, Copy, Debug)]
pub(super) struct Place {
    pub(super) index: usize,
    pub(super) in_result: Option<usize>,
}

impl Content {
    /// Where the next inline pushed goes: after the inlines so far, or, while a field's
    /// result is read, after the inlines of the result of the outermost field, which goes
    /// after the inlines so far when it ends. None inside a field's instruction, which
    /// shows nothing.
    fn place(&self) -> Option<Place> {
        if !self.instructions.is_empty() {
            return None;
        }
        let index = self.out.len();
        match self.fields.first() {
            None => Some(Place {
                index,
                in_result: None,
            }),
            Some(Frame::Result { start, .. }) => Some(Place {
                index,
                in_result: Some(self.results.len().saturating_sub(*start)),
            }),
            Some(Frame::Instruction { .. }) => None,
        }
    }

    fn push(&mut self, inline: ir::Inline) {
        #[cfg(test)]
        super::work(|work| work.inlines += 1);
        match self.fields.last() {
            None => self.out.push(inline),
            // Content between a field's beginning and its separator is its instruction,
            // which shows nothing.
            Some(Frame::Instruction { .. }) => {}
            Some(Frame::Result { .. }) => {
                // The inline is the first with a style of every result it reaches that
                // has none yet: those above the innermost instruction, whose content is
                // not shown. Each result gets its style once.
                if let Some(first) = style_of(&inline) {
                    let above = self.instructions.last().map_or(0, |&at| at + 1);
                    while let Some(&at) = self.unstyled.last() {
                        if at < above {
                            break;
                        }
                        if let Some(Frame::Result { style, .. }) = self.fields.get_mut(at) {
                            *style = first;
                        }
                        self.unstyled.pop();
                    }
                }
                self.results.push(inline);
            }
        }
    }

    /// Text, with tabs as inlines of their own and other control characters, which IR
    /// text does not hold, as spaces (line ends) or left out.
    fn text(&mut self, text: &str, style: ir::RunStyleId) {
        let mut piece = String::new();
        for c in text.chars() {
            match c {
                '\t' => {
                    if !piece.is_empty() {
                        self.push(ir::Inline::text(std::mem::take(&mut piece), style));
                    }
                    self.push(ir::Inline::tab(style));
                }
                '\n' | '\r' => piece.push(' '),
                c if c.is_control() => {}
                c => piece.push(c),
            }
        }
        if !piece.is_empty() {
            self.push(ir::Inline::text(piece, style));
        }
    }

    fn begin(&mut self, style: ir::RunStyleId, forms: Vec<FormKind>) {
        self.instructions.push(self.fields.len());
        self.fields.push(Frame::Instruction {
            text: String::new(),
            cut: false,
            style,
            forms,
        });
    }

    fn instruction(&mut self, more: &str) {
        if let Some(Frame::Instruction { text, cut, .. }) = self.fields.last_mut() {
            for c in more.chars() {
                if text.len() + c.len_utf8() > MAX_INSTRUCTION {
                    *cut = true;
                    break;
                }
                text.push(c);
            }
        }
    }

    fn separate(&mut self) -> Separated {
        let Some(Frame::Instruction {
            text,
            cut,
            style,
            forms,
        }) = self.fields.last_mut()
        else {
            // A separator outside an instruction is stray; Word ignores it.
            return Separated::Other;
        };
        let instruction = FieldInstruction::parse(text);
        let (kind, format) = computed(&instruction);
        let case = case_of(&instruction);
        let separated = match instruction.hyperlink() {
            Some(_) if *cut => Separated::CutLink,
            Some(link) => Separated::Link(link),
            None => Separated::Other,
        };
        let style = *style;
        let form = form_named(&instruction, std::mem::take(forms));
        let takes_style = form.is_none();
        let start = self.results.len();
        if let Some(top) = self.fields.last_mut() {
            *top = Frame::Result {
                kind,
                format,
                case,
                start,
                style,
                link: false,
                form,
            };
        }
        self.instructions.pop();
        if takes_style {
            self.unstyled.push(self.fields.len().saturating_sub(1));
        }
        separated
    }

    /// Starts a link at the start of the result of the field just separated.
    fn start_link(&mut self, target: &Arc<ir::LinkTarget>) {
        if let Some(Frame::Result { link, .. }) = self.fields.last_mut() {
            *link = true;
            self.results.push(links::link_start(target));
        }
    }

    /// Ends the innermost field, and says what it was. The drop-down list of a form shows its
    /// chosen entry, and a check box no text, whatever the document stores as their result, as
    /// in Word (`word-rules/E-form-fields.docx`, cases 22, 23 and 28 to 39). The entry has the
    /// style the field began in, whatever that of a stored result: a hypothesis, since the
    /// cases have one format throughout.
    fn end(&mut self) -> Ended {
        let at = self.fields.len().saturating_sub(1);
        let (kind, format, case, start, style, form) = match self.fields.pop() {
            // An end without a beginning is stray.
            None => return Ended::Other,
            Some(Frame::Instruction {
                text, style, forms, ..
            }) => {
                self.instructions.pop();
                let instruction = FieldInstruction::parse(&text);
                let (kind, format) = computed(&instruction);
                let form = form_named(&instruction, forms);
                (kind, format, case_of(&instruction), None, style, form)
            }
            Some(Frame::Result {
                kind,
                format,
                case,
                start,
                style,
                link,
                form,
            }) => {
                if self.unstyled.last() == Some(&at) {
                    self.unstyled.pop();
                }
                // The link ends with the result.
                if link {
                    self.results.push(ir::Inline::link_end());
                }
                (kind, format, case, Some(start), style, form)
            }
        };
        let ended = match form {
            Some(FormKind::CheckBox) if self.fields.is_empty() => Ended::CheckBox,
            _ => Ended::Other,
        };
        match self.fields.last() {
            // The outermost field: its result is all the shared list holds from its start.
            None => {
                let mut result: Vec<ir::Inline> = match start {
                    Some(start) => self.results.drain(start..).collect(),
                    None => Vec::new(),
                };
                if let Some(form) = form {
                    result.retain(shows_nothing);
                    self.out.append(&mut result);
                    if let FormKind::DropDown(entry) = form {
                        self.text(entry.as_deref().unwrap_or(EMPTY_ENTRY), style);
                    }
                    return ended;
                }
                // The layout shows a value it computes in place of such a field's result,
                // so the ends of links and the bookmarks in it go right after the field.
                let marks: Vec<ir::Inline> = if matches!(kind, ir::FieldKind::Other(_)) {
                    Vec::new()
                } else {
                    let (marks, rest) = result.into_iter().partition(shows_nothing);
                    result = rest;
                    marks
                };
                self.out.push(ir::Inline::Field(
                    ir::Field::new(kind, style)
                        .with_result(result)
                        .with_format(format)
                        .with_case(case),
                ));
                self.out.extend(marks);
            }
            // Inside another field's result, the result stays where it is, part of it; that of
            // a form field Word does not show there (MS-OI29500 2.1.473 a, 2.1.474 a).
            Some(Frame::Result { .. }) => {
                if let (Some(_), Some(start)) = (form, start) {
                    let stored = self.results.split_off(start.min(self.results.len()));
                    self.results
                        .extend(stored.into_iter().filter(shows_nothing));
                }
            }
            // Inside an instruction, its result is part of that instruction, as Word reads
            // `{ HYPERLINK "mailto:{ MERGEFIELD Email }" }`, and is not shown.
            Some(Frame::Instruction { .. }) => {
                if let Some(start) = start {
                    let text: String = self
                        .results
                        .get(start..)
                        .unwrap_or_default()
                        .iter()
                        .filter_map(|inline| match inline {
                            ir::Inline::Text { text, .. } => Some(text.as_str()),
                            _ => None,
                        })
                        .collect();
                    self.results.truncate(start);
                    self.instruction(&text);
                }
            }
        }
        ended
    }

    /// The inlines, with every field still open closed: a field that ends in a later
    /// paragraph keeps the result it has here, and the rest of that result reads as plain
    /// content there. Besides, what the outermost of these fields is.
    fn finish(mut self) -> (Vec<ir::Inline>, Ended) {
        let mut ended = Ended::Other;
        while let Some(field) = self.fields.last_mut() {
            // A form field that ends in a later paragraph may hold its result there.
            let form = match field {
                Frame::Instruction { text, forms, .. } => {
                    form_named(&FieldInstruction::parse(text), std::mem::take(forms))
                }
                Frame::Result { form, .. } => form.take(),
            };
            ended = match form {
                Some(FormKind::CheckBox) => Ended::CheckBox,
                _ => Ended::Other,
            };
            self.end();
        }
        (self.out, ended)
    }
}

/// Whether an inline of a field's result shows nothing: a bookmark, or an end of a link.
fn shows_nothing(inline: &ir::Inline) -> bool {
    matches!(
        inline,
        ir::Inline::LinkStart { .. } | ir::Inline::LinkEnd | ir::Inline::Bookmark { .. }
    )
}

/// The style of an inline that has one.
fn style_of(inline: &ir::Inline) -> Option<ir::RunStyleId> {
    match inline {
        ir::Inline::Text { style, .. }
        | ir::Inline::Tab { style, .. }
        | ir::Inline::Break { style, .. }
        | ir::Inline::Symbol { style, .. }
        | ir::Inline::SoftHyphen { style, .. }
        | ir::Inline::NoBreakHyphen { style, .. } => Some(*style),
        _ => None,
    }
}

/// The names the general formatting switches (`\*`) of a field give, in their order: the
/// argument right after each, up to a quote or another switch written against it, since Word
/// asks for white space after the field's name only (MS-OI29500 2.1.453 a). A `\*` without a
/// name gives none: a hypothesis, since Word may write an error text for it.
fn formats(instruction: &FieldInstruction) -> impl Iterator<Item = &str> {
    let tokens = instruction.tokens();
    tokens
        .iter()
        .zip(tokens.iter().skip(1))
        .filter_map(|pair| match pair {
            (FieldToken::Switch(switch), FieldToken::Argument(argument)) if switch == "*" => {
                Some(argument.trim_start_matches('"'))
            }
            _ => None,
        })
        .map(|argument| argument.split(['\\', '"']).next().unwrap_or(argument))
        .filter(|name| !name.is_empty())
}

/// The case the argument of a general formatting switch gives, if it is one of the case
/// switches.
fn case_named(argument: &str) -> Option<ir::FieldCase> {
    match argument.to_ascii_lowercase().as_str() {
        "upper" => Some(ir::FieldCase::Upper),
        "lower" => Some(ir::FieldCase::Lower),
        "firstcap" => Some(ir::FieldCase::FirstCap),
        "caps" => Some(ir::FieldCase::Caps),
        _ => None,
    }
}

/// The case a field's general formatting switches give the value the layout computes, before
/// or after the number format (ECMA-376 Part 1, §17.16.4.3). Word writes "Twenty-Seven" for
/// `PAGE \* CardText \* Caps` and "TWENTY-SEVENTH" for `PAGE \* OrdText \* Upper`
/// (word-rules/E-number-formats-limits.docx, page 16, #700). Several apply in turn, as
/// Microsoft's knowledge base has it for merge fields (Q118481, Q196724); for the fields
/// the layout computes that is a hypothesis until a reference shows it.
fn case_of(instruction: &FieldInstruction) -> ir::FieldCase {
    formats(instruction)
        .filter_map(case_named)
        .fold(ir::FieldCase::AsWritten, ir::FieldCase::then)
}

/// What a field is and the number format its `\*` switch gives: its name,
/// case-insensitive (`PAGE`, `NUMPAGES`, `SECTIONPAGES` are computed by the layout), then
/// the first of its general formatting switches that is a number format. The case of
/// `ROMAN` and `ALPHABETIC` gives the case of the result; MERGEFORMAT, MERGEFORMATINET,
/// which Word reads as MERGEFORMAT on these fields (MS-OI29500 2.1.459), CHARFORMAT and the
/// case switches are not number formats.
fn computed(instruction: &FieldInstruction) -> (ir::FieldKind, Option<ir::NumberFormat>) {
    let name = instruction.name();
    let kind = match name.to_ascii_uppercase().as_str() {
        "PAGE" => ir::FieldKind::Page,
        "NUMPAGES" => ir::FieldKind::NumPages,
        "SECTIONPAGES" => ir::FieldKind::SectionPages,
        _ => ir::FieldKind::Other(name.to_owned()),
    };
    let format = formats(instruction).find_map(|argument| {
        let upper = argument.chars().next().is_some_and(char::is_uppercase);
        Some(match argument.to_ascii_lowercase().as_str() {
            "mergeformat" | "mergeformatinet" | "charformat" => return None,
            _ if case_named(argument).is_some() => return None,
            "arabic" => ir::NumberFormat::Decimal,
            "roman" if upper => ir::NumberFormat::UpperRoman,
            "roman" => ir::NumberFormat::LowerRoman,
            "alphabetic" if upper => ir::NumberFormat::UpperLetter,
            "alphabetic" => ir::NumberFormat::LowerLetter,
            "ordinal" => ir::NumberFormat::Ordinal,
            "arabicdash" => ir::NumberFormat::NumberInDash,
            "cardtext" => ir::NumberFormat::CardinalText,
            "ordtext" => ir::NumberFormat::OrdinalText,
            "dollartext" => ir::NumberFormat::DollarText,
            "hex" => ir::NumberFormat::Hex,
            _ => ir::NumberFormat::Other(argument.to_owned()),
        })
    });
    (kind, format)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_name_and_the_number_format_of_a_field() {
        let cases = [
            ("PAGE", ir::FieldKind::Page, None),
            (" page  \\* MERGEFORMAT ", ir::FieldKind::Page, None),
            (
                "NUMPAGES \\* roman",
                ir::FieldKind::NumPages,
                Some(ir::NumberFormat::LowerRoman),
            ),
            (
                "SECTIONPAGES \\* ROMAN",
                ir::FieldKind::SectionPages,
                Some(ir::NumberFormat::UpperRoman),
            ),
            (
                "PAGE \\* Arabic \\* MERGEFORMAT",
                ir::FieldKind::Page,
                Some(ir::NumberFormat::Decimal),
            ),
            (
                "PAGE \\* MERGEFORMAT \\* alphabetic",
                ir::FieldKind::Page,
                Some(ir::NumberFormat::LowerLetter),
            ),
            (
                "PAGE \\* ALPHABETIC",
                ir::FieldKind::Page,
                Some(ir::NumberFormat::UpperLetter),
            ),
            (
                "PAGE \\* CardText",
                ir::FieldKind::Page,
                Some(ir::NumberFormat::CardinalText),
            ),
            (
                "PAGE \\* ordtext",
                ir::FieldKind::Page,
                Some(ir::NumberFormat::OrdinalText),
            ),
            (
                "NUMPAGES \\* ArabicDash",
                ir::FieldKind::NumPages,
                Some(ir::NumberFormat::NumberInDash),
            ),
            (
                "PAGE \\* DollarText",
                ir::FieldKind::Page,
                Some(ir::NumberFormat::DollarText),
            ),
            (
                "PAGE \\* Hex",
                ir::FieldKind::Page,
                Some(ir::NumberFormat::Hex),
            ),
            (
                "PAGE \\* GB3",
                ir::FieldKind::Page,
                Some(ir::NumberFormat::Other("GB3".into())),
            ),
            (
                "DATE \\@ \"d MMMM yyyy\"",
                ir::FieldKind::Other("DATE".into()),
                None,
            ),
            // Without a space, in quotes, and after a switch without an argument.
            (
                "PAGE \\*roman",
                ir::FieldKind::Page,
                Some(ir::NumberFormat::LowerRoman),
            ),
            (
                "PAGE \\* \"CardText\" \\* MERGEFORMAT",
                ir::FieldKind::Page,
                Some(ir::NumberFormat::CardinalText),
            ),
            (
                "PAGE \\* \\*Hex",
                ir::FieldKind::Page,
                Some(ir::NumberFormat::Hex),
            ),
            (
                "PAGE \\* MERGEFORMATINET \\* Hex",
                ir::FieldKind::Page,
                Some(ir::NumberFormat::Hex),
            ),
            // Without a space between two switches.
            ("PAGE \\*Lower\\*MERGEFORMAT", ir::FieldKind::Page, None),
            ("PAGE \\*MERGEFORMAT\\*Lower", ir::FieldKind::Page, None),
            (
                "PAGE \\*MERGEFORMAT\\*CHARFORMAT",
                ir::FieldKind::Page,
                None,
            ),
            ("PAGE \\*Lower\\* MERGEFORMAT", ir::FieldKind::Page, None),
            ("PAGE \\*Lower\\#0", ir::FieldKind::Page, None),
            ("PAGE \\*Lower\"0\"", ir::FieldKind::Page, None),
            (
                "PAGE \\*MERGEFORMAT\\*roman",
                ir::FieldKind::Page,
                Some(ir::NumberFormat::LowerRoman),
            ),
            (
                "PAGE \\*Lower\\*\\*\"Hex\"\\*roman",
                ir::FieldKind::Page,
                Some(ir::NumberFormat::Hex),
            ),
            (
                "PAGE \\*Lower\\* Hex",
                ir::FieldKind::Page,
                Some(ir::NumberFormat::Hex),
            ),
            // The switch after an argument takes the next one from it.
            ("PAGE \\*Lower Hex", ir::FieldKind::Page, None),
            ("PAGE \\*Lower\\* \\# Hex", ir::FieldKind::Page, None),
            // Right after a number picture without quotes (#850).
            (
                "PAGE \\# 0.00\\*roman",
                ir::FieldKind::Page,
                Some(ir::NumberFormat::LowerRoman),
            ),
            (
                "PAGE \\#0\\*Hex\\*Upper",
                ir::FieldKind::Page,
                Some(ir::NumberFormat::Hex),
            ),
            // A switch without a name is no unknown format (#850).
            ("PAGE \\*Lower\\*\\#0", ir::FieldKind::Page, None),
            ("PAGE \\*Lower\\*\\h", ir::FieldKind::Page, None),
            ("PAGE \\*Lower\\*\"\"", ir::FieldKind::Page, None),
            ("PAGE \\*Lower\\#\"0\\*\"", ir::FieldKind::Page, None),
            (
                "PAGE \\* \"\" \\* roman",
                ir::FieldKind::Page,
                Some(ir::NumberFormat::LowerRoman),
            ),
            // In quotes written with their escape.
            (
                "PAGE \\* \\\"roman\\\"",
                ir::FieldKind::Page,
                Some(ir::NumberFormat::LowerRoman),
            ),
            // Text in quotes that belongs to another switch opens none.
            ("PAGE \\# \"0\\*\" Hex", ir::FieldKind::Page, None),
            // A case switch is no number format.
            (
                "PAGE \\* Lower \\* ROMAN",
                ir::FieldKind::Page,
                Some(ir::NumberFormat::UpperRoman),
            ),
            ("PAGE \\* FirstCap", ir::FieldKind::Page, None),
            // The first number format counts, and a word without a switch is none.
            (
                "PAGE \\* roman \\* Hex",
                ir::FieldKind::Page,
                Some(ir::NumberFormat::LowerRoman),
            ),
            ("PAGE roman", ir::FieldKind::Page, None),
            ("PAGE \\*", ir::FieldKind::Page, None),
            ("", ir::FieldKind::Other(String::new()), None),
        ];
        for (instruction, kind, format) in cases {
            let read = computed(&FieldInstruction::parse(instruction));
            assert_eq!(read, (kind, format), "{instruction}");
        }
    }

    #[test]
    fn reads_the_case_switch_of_a_field_before_or_after_its_number_format() {
        // #700: E-number-formats-limits.docx writes the case after the number format.
        let cases = [
            ("PAGE \\* CardText \\* Caps", ir::FieldCase::Caps),
            ("PAGE \\* OrdText \\* Upper", ir::FieldCase::Upper),
            ("PAGE \\* Lower \\* ROMAN", ir::FieldCase::Lower),
            ("PAGE \\* FIRSTCAP \\* MERGEFORMAT", ir::FieldCase::FirstCap),
            // In turn, as Microsoft's knowledge base has it (Q118481, Q196724).
            ("PAGE \\* Upper \\* Lower", ir::FieldCase::Lower),
            (
                "PAGE \\* ROMAN \\*lower \\*firstcap",
                ir::FieldCase::LowerFirstCap,
            ),
            (
                "PAGE \\* Lower \\* ROMAN \\* Caps",
                ir::FieldCase::LowerCaps,
            ),
            // Without a space, and in quotes.
            ("PAGE \\* CardText \\*Caps", ir::FieldCase::Caps),
            ("PAGE \\* CardText \\* \"Caps\"", ir::FieldCase::Caps),
            // Without a space between two switches.
            ("PAGE \\*CardText\\*Caps", ir::FieldCase::Caps),
            ("PAGE \\*CardText\\*\"Caps\"", ir::FieldCase::Caps),
            ("PAGE \\*Lower\\*MERGEFORMAT", ir::FieldCase::Lower),
            ("PAGE \\*MERGEFORMAT\\* Upper", ir::FieldCase::Upper),
            ("PAGE \\*Lower\\*Caps", ir::FieldCase::LowerCaps),
            ("PAGE \\*Upper\\#0", ir::FieldCase::Upper),
            ("PAGE \\#0\\*Upper", ir::FieldCase::Upper),
            ("PAGE \\# \"0\"\\*Upper", ir::FieldCase::Upper),
            ("PAGE \\*Lower\\*\\#0", ir::FieldCase::Lower),
            // A `*` alone at the end of a name is no switch (#850).
            ("PAGE \\*Hex* Upper", ir::FieldCase::AsWritten),
            // Not the argument of a general formatting switch.
            ("PAGE Upper", ir::FieldCase::AsWritten),
            ("PAGE \\# Upper", ir::FieldCase::AsWritten),
            ("PAGE \\* Arabic \\* MERGEFORMAT", ir::FieldCase::AsWritten),
            ("Caps \\* Arabic", ir::FieldCase::AsWritten),
            ("PAGE \\*", ir::FieldCase::AsWritten),
            ("", ir::FieldCase::AsWritten),
        ];
        for (instruction, case) in cases {
            let read = case_of(&FieldInstruction::parse(instruction));
            assert_eq!(read, case, "{instruction}");
        }
    }
}
