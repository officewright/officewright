//! The main document part (`w:document`, ECMA-376 Part 1, §17.2), its headers and
//! footers (`w:hdr`, `w:ftr`, §17.10) and its notes (`w:footnotes`, `w:endnotes`, §17.11):
//! the body and the other stories, read into the model.
//!
//! The part is read with an explicit stack of frames rather than recursion, so that
//! tables nested as deep as the XML allows never decide how deep the call stack grows.
//! Every element goes through the Markup Compatibility processor: elements of
//! WordprocessingML are read into the model, one branch of each `mc:AlternateContent`
//! is taken, and everything else is kept in its place as written. The processor
//! understands WordprocessingML, the relationships namespace and the DrawingML the
//! picture reader reads (#312), so a kept element of those namespaces still has its own
//! `mc:MustUnderstand` checked; one of an ignorable namespace is kept without being
//! read, or read in place under `mc:ProcessContent`.

use std::collections::HashMap;

use officewright_opc::Part;
use officewright_opc::mce::{Disposition, Processor};
use officewright_opc::xml::{Event, Input, NsId, Reader, StartTag};

use super::capture::{Budget, Capture, Captured, Paused};
use super::styles::{Properties, check_properties};
use super::{
    A, A_STRICT, O, PIC, PIC_STRICT, R, R_STRICT, V, W, W_STRICT, W10, WNE, WP, WP_STRICT, WPS,
    properties, section, shorten,
};
use crate::diagnostic::{DiagnosticKind, Diagnostics};
use crate::model::Names;
use crate::model::drawing;
use crate::model::shape;
use crate::model::text_box;
use crate::model::vml;
use crate::model::xml::{Span, Sym};
use crate::model::{
    Break, BreakClear, BreakKind, Conformance, ControlLevel, Document, FieldCharKind,
    HyperlinkData, ImageData, Kind, Node, NoteType, PositionTab, PositionTabAlignment,
    PositionTabBase, RevisionData, RevisionKind, RunItem, SectionData, SectionProperties,
    StoryData, StoryKind, TabLeader, TextBoxData,
};
use crate::units::twips_measure;
use crate::{Error, Limits, Result};

/// Where the children of an element go, and what they may be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Level {
    /// Paragraphs, tables and block-level content controls.
    Block,
    /// Runs, hyperlinks and other content of a paragraph.
    Inline,
    /// The content of a run.
    Run,
    /// The rows of a table.
    Row,
    /// The cells of a row.
    Cell,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Parent {
    /// The story's own blocks: the body's, or a header's, footer's or note's.
    Body,
    Node(u32),
}

/// What the root element of a part holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Story {
    /// `w:document`: the body, split into sections.
    Document,
    /// `w:hdr`: a header.
    Header,
    /// `w:ftr`: a footer.
    Footer,
    /// `w:footnotes`: footnotes, each a story of its own.
    Footnotes,
    /// `w:endnotes`: endnotes, each a story of its own.
    Endnotes,
}

impl Story {
    /// The local name of the root element.
    fn root(self) -> &'static str {
        match self {
            Self::Document => "document",
            Self::Header => "hdr",
            Self::Footer => "ftr",
            Self::Footnotes => "footnotes",
            Self::Endnotes => "endnotes",
        }
    }
}

#[derive(Debug)]
enum Frame {
    /// The root element, `w:document`.
    Root,
    /// An element whose children are read at `level` into `parent`.
    Container { parent: Parent, level: Level },
    /// A content control (`w:sdt`): its properties, then its content at `level`.
    ContentControl { node: u32, level: Level },
    /// An `mc:AlternateContent`, and whether one of its branches was taken.
    Alternate { taken: bool },
    /// An element whose children belong to its parent: the branch of an
    /// `mc:AlternateContent` that was taken, or an element to process the content of.
    Transparent,
    /// A text element of a run (`w:t`, `w:instrText`, …).
    Text {
        run: u32,
        kind: TextKind,
        text: String,
    },
    /// A drawing, VML drawing or embedded object of `run`, read as far as the content of
    /// a text box, which the frame above it reads into a story.
    Shape {
        run: u32,
        kind: ShapeKind,
        offset: usize,
        paused: Paused,
    },
}

/// The text box whose content is being read.
#[derive(Debug)]
struct OpenTextBox {
    /// Where its story is among the document's text boxes.
    story: usize,
    /// The frame that reads its content.
    frame: usize,
    /// The blocks of the story it is in, which it continues once it ends.
    outer: Vec<u32>,
}

/// A block-level content control or custom XML element open in the body.
#[derive(Clone, Copy, Debug)]
struct OpenBlock {
    node: u32,
    /// The frame that closes it: the content control's, or the custom XML element's.
    frame: usize,
    /// The frame its blocks are read in, once open (`w:sdtContent`).
    content: Option<usize>,
}

#[derive(Clone, Copy, Debug)]
enum TextKind {
    Text,
    Deleted,
    FieldCode,
    DeletedFieldCode,
}

struct Reading<'d, 'p, 't> {
    c: Capture<'d, 'p, 't>,
    part: &'p Part<'p>,
    story: Story,
    /// The note being read: its frame, id and type.
    note: Option<(usize, i64, NoteType)>,
    names: Names,
    /// The reader's ids of the namespaces read into the model.
    w: [NsId; 2],
    /// The namespaces of the content of a text box (`w:txbxContent`, and in Strict
    /// documents `wne:txbxContent`).
    text_box_names: [NsId; 3],
    r: [NsId; 2],
    mc: NsId,
    body: Vec<u32>,
    /// Where sections end: after this many blocks of the body, with these properties.
    breaks: Vec<(usize, SectionProperties)>,
    last_section: Option<SectionProperties>,
    stack: Vec<Frame>,
    /// For each frame, the index of the frame that says where its children go: its own,
    /// or for a transparent frame that of the frame it hands its children to.
    defining: Vec<usize>,
    /// How many tables are open around the element read now.
    tables_open: usize,
    /// A paragraph whose properties end a section, with the section's properties: the
    /// section ends when the paragraph does.
    pending_break: Option<(u32, SectionProperties)>,
    /// The block-level content controls and custom XML elements open in the body, outermost
    /// first: what a section break inside them continues in the next section.
    open_blocks: Vec<OpenBlock>,
    /// The copies made for the next section that are still open, with the parent each was
    /// added to: a copy is dropped again if nothing more goes into it.
    continued: HashMap<u32, Parent>,
    /// The external target of each hyperlink relationship read so far, interned once
    /// however many links name it.
    link_targets: HashMap<Box<str>, Option<Sym>>,
    /// The image each relationship a picture named so far leads to.
    images: HashMap<Box<str>, Option<u32>>,
    /// Whether the main part's `w:body` has started: elements kept under `w:document` from
    /// then on come after it.
    body_read: bool,
    /// The text box whose content is being read, at most one: Word allows no text box in
    /// another.
    text_box: Option<OpenTextBox>,
    /// Whether a text box's content has just ended, so that the shape that holds it is
    /// read on.
    shape_to_resume: bool,
}

pub(super) fn read(
    document: &mut Document,
    xml: &[u8],
    part: &Part<'_>,
    limits: &Limits,
    diagnostics: &mut Diagnostics,
    budget: &mut Budget,
    story: Story,
) -> Result<()> {
    document.xml_size = document.xml_size.saturating_add(xml.len());
    let part_name = part.name().as_str();
    let input = Input::decode(xml).map_err(|err| Error::from(err.in_part(part_name)))?;
    let mut reader = input.reader(limits.package());
    let mut mce = Processor::new(&mut reader);
    let w = [reader.intern(W), reader.intern(W_STRICT)];
    let r = [reader.intern(R), reader.intern(R_STRICT)];
    // DrawingML and VML too, which the picture readers read inside w:drawing, w:pict and
    // w:object, so that what lies below those goes through Markup Compatibility as the
    // rest of the body does (#312).
    let drawing = [
        A, A_STRICT, WP, WP_STRICT, PIC, PIC_STRICT, V, O, W10, WPS, WNE,
    ]
    .map(|uri| reader.intern(uri));
    for namespace in w.iter().chain(&r).chain(&drawing) {
        mce.understand(*namespace);
    }
    let mc = reader.intern(officewright_opc::mce::NAMESPACE);
    let names = document.names;
    let mut reading = Reading {
        c: Capture::new(document, part_name, input.as_str(), diagnostics, budget),
        part,
        story,
        note: None,
        names,
        w,
        text_box_names: [w[0], w[1], reader.intern(WNE)],
        r,
        mc,
        body: Vec::new(),
        breaks: Vec::new(),
        last_section: None,
        stack: Vec::new(),
        defining: Vec::new(),
        tables_open: 0,
        pending_break: None,
        open_blocks: Vec::new(),
        continued: HashMap::new(),
        link_targets: HashMap::new(),
        images: HashMap::new(),
        body_read: false,
        text_box: None,
        shape_to_resume: false,
    };
    reading
        .run(&mut reader, &mut mce)
        .map_err(|err| match err {
            Error::Malformed { message } if !message.starts_with(part_name) => Error::Malformed {
                message: format!("{part_name}, {message}"),
            },
            other => other,
        })?;
    reading.finish();
    Ok(())
}

impl Reading<'_, '_, '_> {
    fn run(&mut self, reader: &mut Reader<'_>, mce: &mut Processor) -> Result<()> {
        let opc = |err: officewright_opc::Error, part: &str| Error::from(err.in_part(part));
        while let Some(event) = reader.read_event().map_err(|err| opc(err, self.c.part))? {
            match event {
                Event::Start(tag) => {
                    self.c.at = tag.offset();
                    let disposition = mce
                        .start(reader, &tag)
                        .map_err(|err| opc(err, self.c.part))?;
                    self.start(reader, mce, tag, disposition)?;
                }
                Event::End(_) => {
                    self.end()?;
                    mce.end();
                    if std::mem::take(&mut self.shape_to_resume) {
                        self.resume_shape(reader, mce)?;
                    }
                }
                Event::Text(text) => match self.stack.last_mut() {
                    Some(Frame::Text { text: buffer, .. }) => buffer.push_str(&text),
                    _ if text.trim().is_empty() => {}
                    _ => {
                        let offset = reader.offset();
                        self.c
                            .diagnose(offset, DiagnosticKind::UnexpectedContent, || {
                                format!(
                                    "text {:?} outside a text element is ignored",
                                    shorten(text.trim())
                                )
                            });
                    }
                },
                Event::Comment(_) | Event::ProcessingInstruction(_) => {}
                _ => {}
            }
        }
        Ok(())
    }

    fn start(
        &mut self,
        reader: &mut Reader<'_>,
        mce: &mut Processor,
        tag: StartTag<'_>,
        disposition: Disposition,
    ) -> Result<()> {
        let name = tag.name();
        if self.stack.is_empty() {
            // A header or footer part is read by its root, whichever kind of relationship
            // reached it first: each reference's kind is checked against it later.
            let other = match self.story {
                Story::Header => Some(Story::Footer),
                Story::Footer => Some(Story::Header),
                _ => None,
            };
            if let Some(other) = other.filter(|other| {
                name.is(self.w[0], other.root()) || name.is(self.w[1], other.root())
            }) {
                self.story = other;
            }
            let root = self.story.root();
            let conformance = if name.is(self.w[0], root) {
                Conformance::Transitional
            } else if name.is(self.w[1], root) {
                Conformance::Strict
            } else {
                return Err(self.malformed(
                    reader,
                    &tag,
                    format!(
                        "the root element is <{}>, not w:{root}",
                        shorten(name.qname().as_str())
                    ),
                ));
            };
            match self.story {
                Story::Document => {
                    self.c.document.conformance = conformance;
                    self.push(Frame::Root);
                }
                // A header's or footer's blocks are the children of its root.
                Story::Header | Story::Footer => self.push(Frame::Container {
                    parent: Parent::Body,
                    level: Level::Block,
                }),
                Story::Footnotes | Story::Endnotes => self.push(Frame::Root),
            }
            return Ok(());
        }
        if let Some(Frame::Alternate { taken }) = self.stack.last_mut() {
            let choice = name.is(self.mc, "Choice");
            let take = !*taken
                && (name.is(self.mc, "Fallback")
                    || (choice
                        && mce
                            .is_selectable(reader, &tag)
                            .map_err(|err| Error::from(err.in_part(self.c.part)))?));
            if take {
                *taken = true;
                self.push(Frame::Transparent);
            } else {
                return self.c.skip(reader, mce);
            }
            return Ok(());
        }
        if name.is(self.mc, "AlternateContent") {
            self.push(Frame::Alternate { taken: false });
            return Ok(());
        }
        match disposition {
            Disposition::ProcessContent => {
                self.push(Frame::Transparent);
                return Ok(());
            }
            Disposition::Understood if self.is_w(&tag) => {}
            _ => return self.keep(reader, mce, tag),
        }
        let local = name.local();
        let frame = self.context();
        match frame {
            Context::Root => match (self.story, local) {
                (Story::Document, "body") => {
                    self.body_read = true;
                    self.push(Frame::Container {
                        parent: Parent::Body,
                        level: Level::Block,
                    });
                    Ok(())
                }
                (Story::Footnotes, "footnote") | (Story::Endnotes, "endnote") => {
                    self.open_note(reader, mce, tag)
                }
                // w:background and the like: kept for writing in a later version.
                _ => {
                    let span = self.c.capture(reader, mce, tag, None)?;
                    self.keep_at_root(span);
                    Ok(())
                }
            },
            Context::Text => {
                let offset = tag.offset();
                self.c
                    .diagnose(offset, DiagnosticKind::UnexpectedContent, || {
                        format!(
                            "element <{}> inside text is ignored",
                            shorten(name.qname().as_str())
                        )
                    });
                self.c.skip(reader, mce)
            }
            Context::ContentControl { node, level } => match local {
                "sdtPr" | "sdtEndPr" => self.property(reader, mce, tag, node),
                "sdtContent" => {
                    self.push(Frame::Container {
                        parent: Parent::Node(node),
                        level,
                    });
                    let frame = self.stack.len() - 1;
                    if let Some(open) = self.open_blocks.last_mut() {
                        if open.node == node && open.content.is_none() {
                            open.content = Some(frame);
                        }
                    }
                    Ok(())
                }
                // Word allows bookmarks in a row-, cell- or inline-level control itself,
                // outside its content (MS-OI29500 §17.5.2.30(a), §17.5.2.31(a),
                // §17.5.2.32(a)), where they stand among what the content holds; it has no
                // such note for a block-level control.
                "bookmarkStart" | "bookmarkEnd" if level != Level::Block => self.bookmark(
                    reader,
                    mce,
                    tag,
                    Parent::Node(node),
                    local == "bookmarkStart",
                ),
                _ => self.keep(reader, mce, tag),
            },
            Context::Container { parent, level } => self.child(reader, mce, tag, parent, level),
        }
    }

    /// An element of WordprocessingML inside a container.
    fn child(
        &mut self,
        reader: &mut Reader<'_>,
        mce: &mut Processor,
        tag: StartTag<'_>,
        parent: Parent,
        level: Level,
    ) -> Result<()> {
        let local = tag.name().local();
        let parent_kind = match parent {
            Parent::Node(node) => self.c.document.node(node).map(|node| &node.kind),
            Parent::Body => None,
        };
        // Properties of the parent element come first in it.
        let property = matches!(
            (parent_kind, local),
            (Some(Kind::Paragraph { .. }), "pPr")
                | (Some(Kind::Run { .. }), "rPr")
                | (Some(Kind::Table { .. }), "tblPr" | "tblGrid")
                | (Some(Kind::Row), "trPr" | "tblPrEx")
                | (Some(Kind::Cell), "tcPr")
                | (Some(Kind::Wrapper), "customXmlPr" | "smartTagPr")
        );
        if property {
            if let Parent::Node(node) = parent {
                return self.property(reader, mce, tag, node);
            }
        }
        match (level, local) {
            (Level::Block, "p") => {
                self.open(parent, Kind::Paragraph { style: None }, Level::Inline)
            }
            // Block-level w:ins, w:del, w:moveFrom and w:moveTo (around paragraphs or
            // rows) and a w:tbl written inside a paragraph are kept without being read.
            (Level::Block, "tbl") => self.open(
                parent,
                Kind::Table {
                    columns: Vec::new(),
                },
                Level::Row,
            ),
            (Level::Block, "sectPr")
                if parent == Parent::Body
                    && self.story == Story::Document
                    && self.text_box.is_none() =>
            {
                let place = self.c.place(tag.offset());
                let span = self
                    .c
                    .capture(reader, mce, tag, Some(Disposition::Understood))?;
                let element = span.of(&self.c.document.tokens, &self.c.document.strings);
                let properties = section::read(element, &self.names, &place, self.c.diagnostics);
                self.last_section = Some(properties);
                Ok(())
            }
            (Level::Row, "tr") => self.open(parent, Kind::Row, Level::Cell),
            (Level::Cell, "tc") => self.open(parent, Kind::Cell, Level::Block),
            (Level::Block | Level::Inline | Level::Row | Level::Cell, "sdt") => {
                let control = match level {
                    Level::Block => ControlLevel::Block,
                    Level::Inline => ControlLevel::Inline,
                    Level::Row => ControlLevel::Row,
                    _ => ControlLevel::Cell,
                };
                let node = self.add(parent, Kind::ContentControl { level: control })?;
                self.push(Frame::ContentControl { node, level });
                self.note_open_block(node, level, None);
                Ok(())
            }
            (Level::Block | Level::Row | Level::Cell, "customXml")
            | (Level::Inline, "customXml" | "smartTag" | "dir" | "bdo") => {
                self.open(parent, Kind::Wrapper, level)?;
                if let Some(Frame::Container {
                    parent: Parent::Node(node),
                    ..
                }) = self.stack.last()
                {
                    let (node, frame) = (*node, self.stack.len() - 1);
                    self.note_open_block(node, level, Some(frame));
                }
                Ok(())
            }
            (Level::Inline, "r") => self.open(
                parent,
                Kind::Run {
                    content: Vec::new(),
                },
                Level::Run,
            ),
            (Level::Block | Level::Inline | Level::Row | Level::Cell, "bookmarkStart") => {
                self.bookmark(reader, mce, tag, parent, true)
            }
            (Level::Block | Level::Inline | Level::Row | Level::Cell, "bookmarkEnd") => {
                self.bookmark(reader, mce, tag, parent, false)
            }
            (Level::Inline, "hyperlink") => {
                let data = self.hyperlink(&tag);
                self.open(parent, Kind::Hyperlink(Box::new(data)), Level::Inline)
            }
            (Level::Inline, "ins" | "del" | "moveFrom" | "moveTo") => {
                let kind = match local {
                    "ins" => RevisionKind::Insertion,
                    "del" => RevisionKind::Deletion,
                    "moveFrom" => RevisionKind::MoveFrom,
                    _ => RevisionKind::MoveTo,
                };
                let data = RevisionData {
                    kind,
                    author: self.w_attribute(&tag, "author").map(Into::into),
                    date: self.w_attribute(&tag, "date").map(Into::into),
                };
                self.open(parent, Kind::Revision(Box::new(data)), Level::Inline)
            }
            (Level::Inline, "fldSimple") => {
                if self.w_attribute(&tag, "instr").is_none() {
                    self.c
                        .diagnose(tag.offset(), DiagnosticKind::InvalidValue, || {
                            "w:fldSimple has no w:instr; its instruction is empty".into()
                        });
                }
                let instruction = self.w_attribute(&tag, "instr").unwrap_or_default().into();
                self.open(parent, Kind::SimpleField { instruction }, Level::Inline)
            }
            (Level::Run, _) => match parent {
                Parent::Node(run) => self.run_content(reader, mce, tag, run),
                Parent::Body => self.keep(reader, mce, tag),
            },
            _ => self.keep(reader, mce, tag),
        }
    }

    /// An element of WordprocessingML inside a run.
    fn run_content(
        &mut self,
        reader: &mut Reader<'_>,
        mce: &mut Processor,
        tag: StartTag<'_>,
        run: u32,
    ) -> Result<()> {
        let text = |kind| Frame::Text {
            run,
            kind,
            text: String::new(),
        };
        let item = match tag.name().local() {
            "t" => return self.push_frame(text(TextKind::Text)),
            "delText" => return self.push_frame(text(TextKind::Deleted)),
            "instrText" => return self.push_frame(text(TextKind::FieldCode)),
            "delInstrText" => return self.push_frame(text(TextKind::DeletedFieldCode)),
            "tab" => RunItem::Tab,
            "ptab" => match self.position_tab(&tag) {
                Some(tab) => RunItem::PositionTab(tab),
                None => return self.keep(reader, mce, tag),
            },
            "cr" => RunItem::CarriageReturn,
            "noBreakHyphen" => RunItem::NoBreakHyphen,
            "softHyphen" => RunItem::SoftHyphen,
            "lastRenderedPageBreak" => RunItem::LastRenderedPageBreak,
            "drawing" => return self.shape(reader, mce, tag, run, ShapeKind::Drawing),
            "pict" => return self.shape(reader, mce, tag, run, ShapeKind::Vml(VmlKind::Drawing)),
            "object" => return self.shape(reader, mce, tag, run, ShapeKind::Vml(VmlKind::Object)),
            "footnoteRef" | "endnoteRef" => RunItem::NoteNumber,
            "separator" => RunItem::Separator,
            "continuationSeparator" => RunItem::ContinuationSeparator,
            "br" => {
                let kind = match self.w_attribute(&tag, "type") {
                    None | Some("textWrapping") => BreakKind::Line,
                    Some("page") => BreakKind::Page,
                    Some("column") => BreakKind::Column,
                    Some(other) => {
                        self.invalid(&tag, "type", other);
                        BreakKind::Line
                    }
                };
                let clear = match self.w_attribute(&tag, "clear") {
                    None | Some("none") => BreakClear::None,
                    Some("left") => BreakClear::Left,
                    Some("right") => BreakClear::Right,
                    Some("all") => BreakClear::All,
                    Some(other) => {
                        self.invalid(&tag, "clear", other);
                        BreakClear::None
                    }
                };
                RunItem::Break(Break::new(kind, clear))
            }
            "fldChar" => {
                let kind = match self.w_attribute(&tag, "fldCharType") {
                    Some("begin") => FieldCharKind::Begin,
                    Some("separate") => FieldCharKind::Separate,
                    Some("end") => FieldCharKind::End,
                    other => {
                        self.invalid(&tag, "fldCharType", other.unwrap_or_default());
                        return self.keep(reader, mce, tag);
                    }
                };
                // The element is kept whole: it may hold form field data (w:ffData).
                let element = self.c.capture(reader, mce, tag, None)?;
                return self.push_item(run, RunItem::FieldChar { kind, element });
            }
            "sym" => {
                let char = self
                    .w_attribute(&tag, "char")
                    .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                    .and_then(char::from_u32);
                let Some(char) = char else {
                    let value = self
                        .w_attribute(&tag, "char")
                        .unwrap_or_default()
                        .to_owned();
                    self.invalid(&tag, "char", &value);
                    return self.keep(reader, mce, tag);
                };
                let font = self.w_attribute(&tag, "font").map(Into::into);
                RunItem::Symbol { font, char }
            }
            local @ ("footnoteReference" | "endnoteReference" | "commentReference") => {
                let Some(id) = self.w_attribute(&tag, "id").and_then(|id| id.parse().ok()) else {
                    let value = self.w_attribute(&tag, "id").unwrap_or_default().to_owned();
                    self.invalid(&tag, "id", &value);
                    return self.keep(reader, mce, tag);
                };
                if local == "commentReference" {
                    RunItem::CommentReference(id)
                } else {
                    // A note whose mark follows its reference has no number of its own and
                    // takes none from the others (§17.11.14, and §17.11.7 for endnotes).
                    let custom_mark = match self.w_attribute(&tag, "customMarkFollows") {
                        None | Some("false" | "off" | "0") => false,
                        Some("true" | "on" | "1") => true,
                        Some(value) => {
                            self.invalid(&tag, "customMarkFollows", value);
                            false
                        }
                    };
                    if local == "footnoteReference" {
                        RunItem::FootnoteReference { id, custom_mark }
                    } else {
                        RunItem::EndnoteReference { id, custom_mark }
                    }
                }
            }
            _ => return self.keep(reader, mce, tag),
        };
        self.push_item(run, item)?;
        // The element is read; whatever it contains is not part of the model.
        self.c.skip(reader, mce)
    }

    fn end(&mut self) -> Result<()> {
        let popped = self.stack.pop();
        self.defining.pop();
        if self
            .open_blocks
            .last()
            .is_some_and(|open| open.frame == self.stack.len())
        {
            self.open_blocks.pop();
        }
        match popped {
            Some(Frame::Text { run, kind, text }) => {
                let text = text.into_boxed_str();
                let item = match kind {
                    TextKind::Text => RunItem::Text(text),
                    TextKind::Deleted => RunItem::DeletedText(text),
                    TextKind::FieldCode => RunItem::FieldCode(text),
                    TextKind::DeletedFieldCode => RunItem::DeletedFieldCode(text),
                };
                // The text was counted against the node limit when its frame opened.
                if let Some(Node {
                    kind: Kind::Run { content },
                    ..
                }) = self.c.document.nodes.get_mut(run as usize)
                {
                    content.push(item);
                }
            }
            Some(Frame::Container {
                parent: Parent::Node(node),
                level,
            }) => {
                let kind = self.c.document.node(node).map(|node| &node.kind);
                let (table, wrapper) = (
                    matches!(kind, Some(Kind::Table { .. })),
                    matches!(kind, Some(Kind::Wrapper)),
                );
                if level == Level::Row && table {
                    self.tables_open = self.tables_open.saturating_sub(1);
                }
                if matches!(&self.pending_break, Some((paragraph, _)) if *paragraph == node) {
                    if let Some((_, properties)) = self.pending_break.take() {
                        self.break_section(properties)?;
                    }
                }
                if wrapper {
                    self.drop_if_empty(node);
                }
            }
            Some(Frame::ContentControl { node, .. }) => self.drop_if_empty(node),
            _ => {}
        }
        let depth = self.stack.len();
        if let Some(open) = self.text_box.take_if(|open| open.frame == depth) {
            self.close_text_box(open);
            self.shape_to_resume = true;
        }
        if self
            .note
            .is_some_and(|(frame, ..)| frame == self.stack.len())
        {
            self.close_note();
        }
        Ok(())
    }

    /// Ends a section after the paragraph just read. Word ties a section to the
    /// paragraph that holds its `w:sectPr` (§17.6.17), even inside a content control,
    /// which marks a range of the document and has no layout of its own; such a control
    /// (or custom XML element) is continued by a copy with the same properties in the
    /// next section, so that a section stays a list of blocks.
    /// `tdf170602_exportContext.docx` of LibreOffice's tests has a cover page in a
    /// content control whose last paragraph ends the first section.
    fn break_section(&mut self, properties: SectionProperties) -> Result<()> {
        self.breaks.push((self.body.len(), properties));
        let mut parent = Parent::Body;
        for i in 0..self.open_blocks.len() {
            let Some(&OpenBlock {
                node: original,
                frame,
                content,
            }) = self.open_blocks.get(i)
            else {
                break;
            };
            let Some(source) = self.c.document.node(original) else {
                continue;
            };
            let kind = match source.kind {
                Kind::ContentControl { level } => Kind::ContentControl { level },
                _ => Kind::Wrapper,
            };
            let properties = source.properties.clone();
            let copy = self.add(parent, kind)?;
            if let Some(node) = self.c.document.nodes.get_mut(copy as usize) {
                node.properties = properties;
            }
            // The paragraph that ends the section is inside the original, so it is not
            // empty and stays; it only stops being the open copy.
            self.continued.remove(&original);
            self.continued.insert(copy, parent);
            for index in std::iter::once(frame).chain(content) {
                match self.stack.get_mut(index) {
                    Some(Frame::ContentControl { node, .. }) => *node = copy,
                    Some(Frame::Container { parent, .. }) => *parent = Parent::Node(copy),
                    _ => {}
                }
            }
            if let Some(open) = self.open_blocks.get_mut(i) {
                open.node = copy;
            }
            parent = Parent::Node(copy);
        }
        Ok(())
    }

    /// Notes a block-level content control or custom XML element of the body as open,
    /// with the frame that closes it and, for a custom XML element, the frame its
    /// children are read in.
    fn note_open_block(&mut self, node: u32, level: Level, content: Option<usize>) {
        if level == Level::Block && self.tables_open == 0 {
            self.open_blocks.push(OpenBlock {
                node,
                frame: self.stack.len() - 1,
                content,
            });
        }
    }

    /// Takes a continued content control or wrapper out again when nothing went into it.
    fn drop_if_empty(&mut self, node: u32) {
        let Some(parent) = self.continued.remove(&node) else {
            return;
        };
        if self
            .c
            .document
            .node(node)
            .is_some_and(|node| !node.children.is_empty())
        {
            return;
        }
        let siblings = match parent {
            Parent::Body => &mut self.body,
            Parent::Node(parent) => match self.c.document.nodes.get_mut(parent as usize) {
                Some(parent) => &mut parent.children,
                None => return,
            },
        };
        if siblings.last() == Some(&node) {
            siblings.pop();
        }
    }

    /// Begins a note (`w:footnote`, `w:endnote`): its blocks are read like a body's. One
    /// without a valid id is kept without being read, with its place among the notes as
    /// any other element of the part's root (#388), as nothing can refer to it.
    fn open_note(
        &mut self,
        reader: &mut Reader<'_>,
        mce: &mut Processor,
        tag: StartTag<'_>,
    ) -> Result<()> {
        let id = self
            .w_attribute(&tag, "id")
            .and_then(|id| id.parse::<i64>().ok());
        let Some(id) = id else {
            let value = self.w_attribute(&tag, "id").unwrap_or_default().to_owned();
            self.invalid(&tag, "id", &value);
            let span = self.c.capture(reader, mce, tag, None)?;
            self.keep_at_root(span);
            return Ok(());
        };
        let note_type = match self.w_attribute(&tag, "type") {
            None => NoteType::Normal,
            Some(value) => NoteType::from_xml(value).unwrap_or_else(|| {
                let value = value.to_owned();
                self.invalid(&tag, "type", &value);
                NoteType::Normal
            }),
        };
        self.push(Frame::Container {
            parent: Parent::Body,
            level: Level::Block,
        });
        self.note = Some((self.stack.len() - 1, id, note_type));
        Ok(())
    }

    /// Ends the note being read: its blocks become a story of the document. Of two notes
    /// with one id, the first is the one references lead to.
    fn close_note(&mut self) {
        let Some((_, id, note_type)) = self.note.take() else {
            return;
        };
        let endnote = self.story == Story::Endnotes;
        let blocks = std::mem::take(&mut self.body);
        let document = &mut *self.c.document;
        let index = document.stories.len() as u32;
        document.stories.push(StoryData {
            kind: StoryKind::Note {
                endnote,
                id,
                note_type,
            },
            blocks,
        });
        let notes = if endnote {
            &mut document.endnotes
        } else {
            &mut document.footnotes
        };
        notes.entry(id).or_insert(index);
    }

    /// Ends reading: splits the body into sections, or keeps a header's or footer's blocks
    /// as a story.
    fn finish(mut self) {
        match self.story {
            Story::Document => {}
            Story::Header | Story::Footer => {
                let kind = if self.story == Story::Header {
                    StoryKind::Header
                } else {
                    StoryKind::Footer
                };
                let blocks = std::mem::take(&mut self.body);
                self.c.document.stories.push(StoryData { kind, blocks });
                return;
            }
            Story::Footnotes | Story::Endnotes => return,
        }
        let mut sections = Vec::with_capacity(self.breaks.len() + 1);
        let mut start = 0;
        for (end, properties) in std::mem::take(&mut self.breaks) {
            let blocks = self.body.get(start..end).unwrap_or_default().to_vec();
            sections.push(SectionData {
                properties,
                blocks,
                ..SectionData::default()
            });
            start = end;
        }
        sections.push(SectionData {
            properties: self.last_section.take().unwrap_or_default(),
            blocks: self.body.get(start..).unwrap_or_default().to_vec(),
            ..SectionData::default()
        });
        self.c.document.sections = sections;
    }

    /// The innermost frame that says where children go; transparent frames and the
    /// branches of `mc:AlternateContent` hand their children to it. Found without
    /// walking the stack, however many transparent frames are open.
    fn context(&self) -> Context {
        let frame = self
            .defining
            .last()
            .and_then(|&index| self.stack.get(index));
        match frame {
            Some(Frame::Container { parent, level }) => Context::Container {
                parent: *parent,
                level: *level,
            },
            Some(Frame::ContentControl { node, level }) => Context::ContentControl {
                node: *node,
                level: *level,
            },
            Some(Frame::Text { .. }) => Context::Text,
            Some(
                Frame::Root | Frame::Alternate { .. } | Frame::Transparent | Frame::Shape { .. },
            )
            | None => Context::Root,
        }
    }

    fn push(&mut self, frame: Frame) {
        let defining = match frame {
            // The root element is pushed first, so a transparent frame always has one
            // below it; the fallback only keeps this total.
            Frame::Alternate { .. } | Frame::Transparent => {
                self.defining.last().copied().unwrap_or(self.stack.len())
            }
            _ => self.stack.len(),
        };
        self.stack.push(frame);
        self.defining.push(defining);
    }

    /// Adds a node to `parent` and reads its children at `level`.
    fn open(&mut self, parent: Parent, kind: Kind, level: Level) -> Result<()> {
        if matches!(kind, Kind::Table { .. }) {
            self.tables_open += 1;
        }
        let node = self.add(parent, kind)?;
        self.push(Frame::Container {
            parent: Parent::Node(node),
            level,
        });
        Ok(())
    }

    fn add(&mut self, parent: Parent, kind: Kind) -> Result<u32> {
        self.c.spend(1)?;
        let index = self.c.document.nodes.len() as u32;
        let parent_index = match parent {
            Parent::Body => Node::NO_PARENT,
            Parent::Node(parent) => parent,
        };
        self.c.document.nodes.push(Node {
            kind,
            parent: parent_index,
            properties: Vec::new(),
            children: Vec::new(),
        });
        match parent {
            Parent::Body => self.body.push(index),
            Parent::Node(parent) => {
                if let Some(parent) = self.c.document.nodes.get_mut(parent as usize) {
                    parent.children.push(index);
                }
            }
        }
        Ok(index)
    }

    fn push_item(&mut self, run: u32, item: RunItem) -> Result<()> {
        self.c.spend(1)?;
        if let Some(Node {
            kind: Kind::Run { content },
            ..
        }) = self.c.document.nodes.get_mut(run as usize)
        {
            content.push(item);
        }
        Ok(())
    }

    fn push_frame(&mut self, frame: Frame) -> Result<()> {
        self.c.spend(1)?;
        self.push(frame);
        Ok(())
    }

    /// Reads a property element of `node` and keeps it with the node.
    fn property(
        &mut self,
        reader: &mut Reader<'_>,
        mce: &mut Processor,
        tag: StartTag<'_>,
        node: u32,
    ) -> Result<()> {
        let offset = tag.offset();
        let span = self
            .c
            .capture(reader, mce, tag, Some(Disposition::Understood))?;
        let kind = self.c.document.node(node).map(|node| &node.kind);
        let (paragraph, table) = (
            matches!(kind, Some(Kind::Paragraph { .. })),
            matches!(kind, Some(Kind::Table { .. })),
        );
        if paragraph {
            self.section_break(node, span, offset);
        }
        if table && self.c.document.element(span).is(&self.names.w, "tblGrid") {
            let columns = self.grid(span, offset);
            if let Some(Node {
                kind: Kind::Table { columns: table },
                ..
            }) = self.c.document.nodes.get_mut(node as usize)
            {
                *table = columns;
            }
        }
        let local = self.c.document.element(span).local_name();
        let which = match (self.c.document.node(node).map(|node| &node.kind), local) {
            (Some(Kind::Run { .. }), "rPr") => Some(Properties::Run),
            (Some(Kind::Paragraph { .. }), "pPr") => Some(Properties::Paragraph),
            (Some(Kind::Table { .. }), "tblPr") | (Some(Kind::Row), "tblPrEx") => {
                Some(Properties::Table)
            }
            (Some(Kind::Row), "trPr") => Some(Properties::Row),
            (Some(Kind::Cell), "tcPr") => Some(Properties::Cell),
            _ => None,
        };
        if let Some(which) = which {
            let names = self.names;
            check_properties(&mut self.c, &names, span, &[], which, offset);
        }
        if let Some(node) = self.c.document.nodes.get_mut(node as usize) {
            node.properties.push(span);
        }
        Ok(())
    }

    /// A `w:sectPr` in the properties of a paragraph ends a section after the paragraph
    /// (see [`break_section`](Self::break_section)). Word never writes one in a table cell,
    /// where its section break command splits the table instead; one found there ends no
    /// section. Word shows no page to match: it does not open such a document (#33).
    fn section_break(&mut self, paragraph: u32, p_pr: Span, offset: usize) {
        // Only the body has sections.
        // A text box has no sections either.
        if self.tables_open > 0 || self.story != Story::Document || self.text_box.is_some() {
            return;
        }
        let place = self.c.place(offset);
        let p_pr = p_pr.of(&self.c.document.tokens, &self.c.document.strings);
        let Some(sect_pr) = p_pr
            .children_through_alternates(self.names.mc)
            .find(|c| c.is(&self.names.w, "sectPr"))
        else {
            return;
        };
        let properties = section::read(sect_pr, &self.names, &place, self.c.diagnostics);
        self.pending_break = Some((paragraph, properties));
    }

    /// The widths of the columns of a `w:tblGrid`.
    fn grid(&mut self, tbl_grid: Span, offset: usize) -> Vec<Option<officewright_core::Pt>> {
        let w = self.names.w;
        let place = self.c.place(offset);
        let mut columns = Vec::new();
        for col in tbl_grid
            .of(&self.c.document.tokens, &self.c.document.strings)
            .children_through_alternates(self.names.mc)
        {
            if !col.is(&w, "gridCol") {
                continue;
            }
            let width = col.attribute(&w, "w");
            let length = width.and_then(|width| twips_measure(width, false));
            if let (Some(width), None) = (width, length) {
                section::invalid(self.c.diagnostics, &place, col, "w", width);
            }
            columns.push(length);
        }
        columns
    }

    /// A hyperlink's external target, its anchor, the location in its target, the frame
    /// it opens in, its tooltip and whether it goes into the list of links followed
    /// (ECMA-376 Part 1, §17.16.22).
    fn hyperlink(&mut self, tag: &StartTag<'_>) -> HyperlinkData {
        let id = self.r.iter().find_map(|&r| tag.attribute(Some(r), "id"));
        let history = self.w_attribute(tag, "history").and_then(|value| {
            let on = match value {
                "true" | "on" | "1" => Some(true),
                "false" | "off" | "0" => Some(false),
                _ => None,
            };
            if on.is_none() {
                self.invalid(tag, "history", value);
            }
            on
        });
        HyperlinkData {
            target: id.and_then(|id| self.link_target(tag, id)),
            anchor: self.w_attribute(tag, "anchor").map(Into::into),
            doc_location: self.w_attribute(tag, "docLocation").map(Into::into),
            target_frame: self.w_attribute(tag, "tgtFrame").map(Into::into),
            tooltip: self.w_attribute(tag, "tooltip").map(Into::into),
            history,
        }
    }

    /// A bookmark's start (`w:bookmarkStart`, ECMA-376 Part 1, §17.13.6.2) or end
    /// (`w:bookmarkEnd`, §17.13.6.1), kept as read where it stands: in a paragraph, among
    /// blocks, between the rows of a table or between the cells of a row. Its id, and the
    /// name and columns of a start, are checked here and read by its view.
    fn bookmark(
        &mut self,
        reader: &mut Reader<'_>,
        mce: &mut Processor,
        tag: StartTag<'_>,
        parent: Parent,
        start: bool,
    ) -> Result<()> {
        let element = if start {
            "w:bookmarkStart"
        } else {
            "w:bookmarkEnd"
        };
        match self.w_attribute(&tag, "id") {
            None => self
                .c
                .diagnose(tag.offset(), DiagnosticKind::InvalidValue, || {
                    format!("{element} has no w:id")
                }),
            Some(id) if properties::integer(id).is_none() => {
                let id = id.to_owned();
                self.invalid(&tag, "id", &id);
            }
            Some(_) => {}
        }
        if start {
            if self.w_attribute(&tag, "name").is_none() {
                self.c
                    .diagnose(tag.offset(), DiagnosticKind::InvalidValue, || {
                        format!("{element} has no w:name")
                    });
            }
            for column in ["colFirst", "colLast"] {
                if let Some(value) = self.w_attribute(&tag, column) {
                    if properties::integer(value).is_none() {
                        let value = value.to_owned();
                        self.invalid(&tag, column, &value);
                    }
                }
            }
        }
        let span = self
            .c
            .capture(reader, mce, tag, Some(Disposition::Understood))?;
        let kind = if start {
            Kind::BookmarkStart(span)
        } else {
            Kind::BookmarkEnd(span)
        };
        self.add(parent, kind).map(drop)
    }

    /// The external target of a relationship of the part. A target is copied once,
    /// however many links name it: it comes from another part, so its length is not
    /// bounded by the links.
    fn link_target(&mut self, tag: &StartTag<'_>, id: &str) -> Option<Sym> {
        if let Some(&target) = self.link_targets.get(id) {
            return target;
        }
        let Some(relationship) = self.part.relationships().get(id) else {
            self.c
                .diagnose(tag.offset(), DiagnosticKind::InvalidValue, || {
                    format!(
                        "hyperlink r:id=\"{}\" names no relationship; the link is ignored",
                        shorten(id)
                    )
                });
            return None;
        };
        let target = (relationship.target_mode() == officewright_opc::TargetMode::External)
            .then(|| self.c.document.strings.intern(relationship.target()));
        self.link_targets.insert(id.into(), target);
        target
    }

    /// Keeps an element without understanding it, where it is.
    fn keep(
        &mut self,
        reader: &mut Reader<'_>,
        mce: &mut Processor,
        tag: StartTag<'_>,
    ) -> Result<()> {
        let span = self.c.capture(reader, mce, tag, None)?;
        match self.context() {
            Context::Container {
                parent: Parent::Node(run),
                level: Level::Run,
            } => self.push_item(run, RunItem::Other(span)),
            Context::Container { parent, .. } => self.add(parent, Kind::Other(span)).map(drop),
            Context::ContentControl { node, .. } => {
                self.add(Parent::Node(node), Kind::Other(span)).map(drop)
            }
            Context::Root => {
                self.keep_at_root(span);
                Ok(())
            }
            Context::Text => Ok(()),
        }
    }

    /// Notes an element kept under the main part's `w:document`, before or after its
    /// body, or under `w:footnotes` or `w:endnotes`, among their notes (#388). The roots
    /// of headers and footers hold blocks, so they keep none.
    fn keep_at_root(&mut self, span: Span) {
        let document = &mut *self.c.document;
        match self.story {
            Story::Document => document.root_elements.push((span, self.body_read)),
            Story::Footnotes | Story::Endnotes => {
                let before = document.stories.len() as u32;
                let endnotes = self.story == Story::Endnotes;
                document.note_root_elements.push((span, endnotes, before));
            }
            Story::Header | Story::Footer => {}
        }
    }

    /// A drawing (`w:drawing`), a VML drawing (`w:pict`) or an embedded object
    /// (`w:object`), kept whole but for the content of the text boxes (`w:txbxContent`)
    /// of a drawing or a VML drawing, which is read into the model as stories of their
    /// own, each in its place. Word allows no text box in another, nor in a note
    /// (MS-OI29500, Part 4, §14.9.1.1(a)): one there is kept with its shape, read no
    /// further, and reported.
    fn shape(
        &mut self,
        reader: &mut Reader<'_>,
        mce: &mut Processor,
        tag: StartTag<'_>,
        run: u32,
        kind: ShapeKind,
    ) -> Result<()> {
        let offset = tag.offset();
        let within = if self.text_box.is_some() {
            Some("another text box")
        } else if self.note.is_some() {
            Some("a note")
        } else {
            None
        };
        // An embedded object is shown by its preview picture, and its text boxes are not
        // read either.
        let object = matches!(kind, ShapeKind::Vml(VmlKind::Object));
        if within.is_some() || object {
            let element = self
                .c
                .capture(reader, mce, tag, Some(Disposition::Understood))?;
            let document = &*self.c.document;
            let left_out = !object
                && text_box::contents(document.element(element), &document.names)
                    .next()
                    .is_some();
            if let Some(within) = within.filter(|_| left_out) {
                self.c
                    .diagnose(offset, DiagnosticKind::UnexpectedContent, || {
                        format!("a text box in {within} is left out, as Word allows none there")
                    });
            }
            return self.finish_shape(run, kind, offset, element, false);
        }
        match self
            .c
            .capture_shape(reader, mce, tag, self.text_box_names)?
        {
            Captured::Whole(element) => self.finish_shape(run, kind, offset, element, true),
            Captured::Paused(paused) => self.open_text_box(run, kind, offset, paused),
        }
    }

    /// Begins the content of a text box of a shape whose capture paused at it: its blocks
    /// are read like a body's, into a story of their own.
    fn open_text_box(
        &mut self,
        run: u32,
        kind: ShapeKind,
        offset: usize,
        paused: Paused,
    ) -> Result<()> {
        self.c.spend(1)?;
        let document = &mut *self.c.document;
        let story = document.text_boxes.len();
        document.text_boxes.push(TextBoxData {
            content: paused.content,
            blocks: Vec::new(),
        });
        self.push(Frame::Shape {
            run,
            kind,
            offset,
            paused,
        });
        self.push(Frame::Container {
            parent: Parent::Body,
            level: Level::Block,
        });
        let outer = std::mem::take(&mut self.body);
        self.text_box = Some(OpenTextBox {
            story,
            frame: self.stack.len() - 1,
            outer,
        });
        Ok(())
    }

    /// Ends the content of a text box: its blocks become its story, and the story it is in
    /// goes on.
    fn close_text_box(&mut self, open: OpenTextBox) {
        let blocks = std::mem::replace(&mut self.body, open.outer);
        if let Some(data) = self.c.document.text_boxes.get_mut(open.story) {
            data.blocks = blocks;
        }
    }

    /// Reads on the shape whose text box's content has just ended.
    fn resume_shape(&mut self, reader: &mut Reader<'_>, mce: &mut Processor) -> Result<()> {
        if !matches!(self.stack.last(), Some(Frame::Shape { .. })) {
            return Ok(());
        }
        self.defining.pop();
        let Some(Frame::Shape {
            run,
            kind,
            offset,
            paused,
        }) = self.stack.pop()
        else {
            return Ok(());
        };
        match self.c.resume(reader, mce, paused, self.text_box_names)? {
            Captured::Whole(element) => self.finish_shape(run, kind, offset, element, true),
            Captured::Paused(paused) => self.open_text_box(run, kind, offset, paused),
        }
    }

    /// Adds a shape read to its run, with the image its picture or preview shows read from
    /// the package: the part that names among the relationships of the part being read
    /// the picture's `r:embed` in a drawing, or `v:imagedata`'s `r:id` in VML, the only
    /// relationship Word takes for it in a document (MS-OI29500, Part 4,
    /// §19.1.2.11(p, q)), read once however many pictures show it. An image the package
    /// does not have is reported, and the picture shows none; one outside the package
    /// (`r:link`, or an external relationship) is never loaded. Each value of the shape
    /// that its readers do not take is reported too; they read it as not written. The
    /// content of a text box that none of its text boxes shows, as that of a second
    /// `v:textbox` of a shape, is reported as left out (`text_boxes`: whether its text
    /// boxes were read).
    fn finish_shape(
        &mut self,
        run: u32,
        kind: ShapeKind,
        offset: usize,
        element: Span,
        text_boxes: bool,
    ) -> Result<()> {
        if text_boxes {
            self.report_unseen_text_boxes(element, offset);
        }
        if matches!(kind, ShapeKind::Vml(_)) {
            self.register_shape_types(element);
        }
        let names = &self.names;
        let document = &*self.c.document;
        let embed = match kind {
            ShapeKind::Drawing => drawing::picture(document.element(element), &document.names)
                .and_then(|picture| drawing::embedded_image(picture, &document.names)),
            ShapeKind::Vml(_) => vml::picture(document.element(element), &document.names)
                .and_then(|shape| vml::embedded_image(shape, &document.names)),
        }
        .map(str::to_owned);
        self.c
            .check_in(["", ""], element, offset, |element, report| match kind {
                ShapeKind::Drawing => {
                    drawing::check(element, names, report);
                    text_box::check(element, names, report);
                    shape::check(element, names, report);
                }
                ShapeKind::Vml(VmlKind::Drawing) => {
                    vml::check(element, names, report);
                    text_box::check(element, names, report);
                    text_box::check_shape_types(element, names, report);
                    shape::check(element, names, report);
                }
                ShapeKind::Vml(VmlKind::Object) => {
                    vml::check(element, names, report);
                    text_box::check_shape_types(element, names, report);
                }
            });
        let image = match embed {
            Some(id) => self.image(&id, offset)?,
            None => None,
        };
        let item = match kind {
            ShapeKind::Drawing => RunItem::Drawing {
                element,
                image,
                text_boxes,
            },
            ShapeKind::Vml(VmlKind::Drawing) => RunItem::VmlDrawing {
                element,
                image,
                text_boxes,
            },
            ShapeKind::Vml(VmlKind::Object) => RunItem::Object { element, image },
        };
        self.push_item(run, item)
    }

    /// Registers the values of the VML shape types (`v:shapetype`) of the drawing of
    /// `element` by their ids, the first of each, for the shapes that name them anywhere in
    /// the document.
    fn register_shape_types(&mut self, element: Span) {
        let document = &mut *self.c.document;
        let names = document.names;
        let found: Vec<(Box<str>, Span)> = document
            .element(element)
            .children_through_alternates(names.mc)
            .filter(|child| child.is(&names.v, "shapetype"))
            .filter_map(|shape_type| {
                Some((
                    shape_type.attribute(&[None], "id")?.into(),
                    shape_type.span(),
                ))
            })
            .collect();
        for (id, span) in found {
            if !document.vml_shape_types.contains_key(&id) {
                let values = text_box::shape_type_values(document.element(span), &names);
                document.vml_shape_types.insert(id, values);
            }
        }
    }

    /// Reports each text box content read in the shape of `element` that none of its text
    /// boxes shows, which is left out.
    fn report_unseen_text_boxes(&mut self, element: Span, offset: usize) {
        let document = &*self.c.document;
        let shape = document.element(element);
        let first = document
            .text_boxes
            .partition_point(|story| story.content < shape.index());
        let read = document
            .text_boxes
            .get(first..)
            .unwrap_or_default()
            .iter()
            .take_while(|story| story.content < shape.end())
            .count();
        if read == 0 {
            return;
        }
        let shown = text_box::contents(shape, &document.names).count();
        for _ in shown..read {
            self.c
                .diagnose(offset, DiagnosticKind::UnexpectedContent, || {
                    "text box content (w:txbxContent) that no text box of its shape shows is left out"
                        .into()
                });
        }
    }

    /// The image the relationship `id` of the part leads to, read the first time a
    /// picture of the package shows it. A relationship the part does not have, a target
    /// that names no part, and a part the package does not have are reported once per
    /// relationship of the part; a part that cannot be read is read and reported once
    /// in the document, however many relationships lead to it. The pictures then show
    /// none; only a limit of the package stops the reading.
    fn image(&mut self, id: &str, offset: usize) -> Result<Option<u32>> {
        if let Some(&image) = self.images.get(id) {
            return Ok(image);
        }
        let image = self.read_image(id, offset)?;
        self.images.insert(id.into(), image);
        Ok(image)
    }

    fn read_image(&mut self, id: &str, offset: usize) -> Result<Option<u32>> {
        let Some(relationship) = self.part.relationships().get(id) else {
            let id = id.to_owned();
            self.c
                .diagnose(offset, DiagnosticKind::UnexpectedContent, || {
                    format!(
                        "a picture names the relationship {}, which the part does not have",
                        shorten(&id)
                    )
                });
            return Ok(None);
        };
        // An external target is never loaded; an internal one that names no part is
        // reported.
        let Some(name) = relationship.target_part() else {
            if relationship.target_mode() == officewright_opc::TargetMode::Internal {
                let target = relationship.target().to_owned();
                self.c
                    .diagnose(offset, DiagnosticKind::UnexpectedContent, || {
                        format!(
                            "a picture's image {} is not a part of the package",
                            shorten(&target)
                        )
                    });
            }
            return Ok(None);
        };
        // Each part is read once, however many relationships lead to it, and so is one
        // that cannot be read.
        if let Some(&index) = self.c.document.image_parts.get(name.as_str()) {
            return Ok(index);
        }
        let Some(part) = self.part.package().part(&name) else {
            self.c
                .diagnose(offset, DiagnosticKind::UnexpectedContent, || {
                    format!(
                        "a picture shows the image {}, which the package does not have",
                        shorten(name.as_str())
                    )
                });
            return Ok(None);
        };
        let bytes = match part.read() {
            Ok(bytes) => bytes,
            Err(err @ officewright_opc::Error::LimitExceeded { .. }) => return Err(err.into()),
            Err(err) => {
                self.c
                    .diagnose(offset, DiagnosticKind::UnexpectedContent, || {
                        format!("a picture's image cannot be read: {err}")
                    });
                self.c
                    .document
                    .image_parts
                    .insert(name.as_str().into(), None);
                return Ok(None);
            }
        };
        let document = &mut *self.c.document;
        let index = document.images.len() as u32;
        document.images.push(ImageData {
            content_type: part.content_type().unwrap_or_default().into(),
            bytes: bytes.into(),
        });
        document
            .image_parts
            .insert(name.as_str().into(), Some(index));
        Ok(Some(index))
    }

    fn is_w(&self, tag: &StartTag<'_>) -> bool {
        tag.name()
            .namespace()
            .is_some_and(|ns| self.w.contains(&ns))
    }

    fn w_attribute<'t>(&self, tag: &'t StartTag<'_>, local: &str) -> Option<&'t str> {
        self.w.iter().find_map(|&w| tag.attribute(Some(w), local))
    }

    /// The absolute position tab `tag` writes (ECMA-376 Part 1, §17.3.3.23), or `None`,
    /// reported, when one of its three attributes, all required, is missing or not valid.
    fn position_tab(&mut self, tag: &StartTag<'_>) -> Option<PositionTab> {
        let alignment = self.w_attribute(tag, "alignment").unwrap_or_default();
        let Some(alignment) = PositionTabAlignment::from_xml(alignment) else {
            self.invalid(tag, "alignment", alignment);
            return None;
        };
        let base = self.w_attribute(tag, "relativeTo").unwrap_or_default();
        let Some(base) = PositionTabBase::from_xml(base) else {
            self.invalid(tag, "relativeTo", base);
            return None;
        };
        let leader = self.w_attribute(tag, "leader").unwrap_or_default();
        // ST_PTabLeader has every leader of a tab stop but the heavy line.
        let Some(leader) = TabLeader::from_xml(leader).filter(|&l| l != TabLeader::Heavy) else {
            self.invalid(tag, "leader", leader);
            return None;
        };
        Some(PositionTab::new(alignment, base, leader))
    }

    fn invalid(&mut self, tag: &StartTag<'_>, attribute: &str, value: &str) {
        let element = tag.name().local();
        self.c
            .diagnose(tag.offset(), DiagnosticKind::InvalidValue, || {
                format!(
                    "w:{element} w:{attribute}=\"{}\" is not valid; it is ignored",
                    shorten(value)
                )
            });
    }

    fn malformed(&self, reader: &Reader<'_>, tag: &StartTag<'_>, message: String) -> Error {
        Error::from(reader.error(tag.offset(), message).in_part(self.c.part))
    }
}

/// Which element of a run holds VML: a drawing (`w:pict`) or an embedded object
/// (`w:object`).
#[derive(Clone, Copy, Debug)]
enum VmlKind {
    Drawing,
    Object,
}

/// Which element of a run holds a shape: a drawing (`w:drawing`) or one of VML.
#[derive(Clone, Copy, Debug)]
enum ShapeKind {
    Drawing,
    Vml(VmlKind),
}

/// Where the children of the innermost element go.
#[derive(Clone, Copy, Debug)]
enum Context {
    Root,
    Container { parent: Parent, level: Level },
    ContentControl { node: u32, level: Level },
    Text,
}
