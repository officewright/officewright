//! The styles part (`w:styles`, ECMA-376 Part 1, §17.7): the document defaults, the
//! latent styles and the styles, each kept whole with the attributes the model types.

use officewright_opc::mce::Processor;
use officewright_opc::xml::{Event, Input, NsId};

use super::capture::{Budget, Capture};
use super::properties::{on_off_attribute, paragraph_properties, run_properties};
use super::table_properties::{cell_properties, row_properties, table_properties};
use super::{R, R_STRICT, W, W_STRICT, shorten};
use crate::diagnostic::{DiagnosticKind, Diagnostics};
use crate::model::styles::{StyleData, StyleKind};
use crate::model::xml::Span;
use crate::model::{Document, Names};
use crate::{Error, Limits, Result};

pub(super) fn read(
    document: &mut Document,
    xml: &[u8],
    part: &str,
    limits: &Limits,
    diagnostics: &mut Diagnostics,
    budget: &mut Budget,
) -> Result<()> {
    let opc = |err: officewright_opc::Error| Error::from(err.in_part(part));
    let input = Input::decode(xml).map_err(opc)?;
    let mut reader = input.reader(limits.package());
    let mut mce = Processor::new(&mut reader);
    let w = [reader.intern(W), reader.intern(W_STRICT)];
    for namespace in w.iter().chain(&[reader.intern(R), reader.intern(R_STRICT)]) {
        mce.understand(*namespace);
    }
    let names = document.names;
    let mut c = Capture::new(document, part, input.as_str(), diagnostics, budget);
    let mut in_root = false;
    while let Some(event) = reader.read_event().map_err(opc)? {
        match event {
            Event::Start(tag) => {
                c.at = tag.offset();
                let disposition = mce.start(&reader, &tag).map_err(opc)?;
                if !in_root {
                    if !is_w(&tag.name(), &w, "styles") {
                        let message = format!(
                            "the root element is <{}>, not w:styles",
                            shorten(tag.name().qname().as_str())
                        );
                        return Err(opc(reader.error(tag.offset(), message)));
                    }
                    in_root = true;
                    continue;
                }
                let offset = tag.offset();
                // An mc:AlternateContent is kept whole, and the children of the branch it
                // takes are read in its place; so are the children of an ignorable element
                // whose content mc:ProcessContent names.
                let span = c.capture(&mut reader, &mut mce, tag, Some(disposition))?;
                for span in c.through_alternates(span) {
                    child(&mut c, &names, span, offset);
                }
            }
            Event::End(_) => mce.end(),
            _ => {}
        }
    }
    Ok(())
}

/// Reads a child of `w:styles`.
fn child(c: &mut Capture<'_, '_, '_>, names: &Names, span: Span, offset: usize) {
    let defaults = match c.document.element(span).local_in(&names.w) {
        Some("docDefaults") => true,
        Some("latentStyles") => false,
        Some("style") => return style(c, names, span, offset),
        // Kept with the document's tokens for writing; nothing refers to it.
        _ => return,
    };
    let (local, slot) = if defaults {
        ("docDefaults", &mut c.document.styles.defaults)
    } else {
        ("latentStyles", &mut c.document.styles.latent)
    };
    if slot.is_some() {
        c.diagnose(offset, DiagnosticKind::UnexpectedContent, || {
            format!("a second w:{local} is ignored")
        });
        return;
    }
    *slot = Some(span);
    if defaults {
        let run = ["rPrDefault", "rPr"];
        check_properties(c, names, span, &run, Properties::Run, offset);
        let paragraph = ["pPrDefault", "pPr"];
        check_properties(c, names, span, &paragraph, Properties::Paragraph, offset);
    }
}

fn is_w(name: &officewright_opc::xml::Name<'_>, w: &[NsId; 2], local: &str) -> bool {
    w.iter().any(|&namespace| name.is(namespace, local))
}

/// Adds a `w:style` to the document's styles.
fn style(c: &mut Capture<'_, '_, '_>, names: &Names, span: Span, offset: usize) {
    let w = &names.w;
    let element = c.document.element(span);
    let kind = match element.attribute(w, "type") {
        // A style without w:type is a paragraph style, the attribute's default.
        None | Some("paragraph") => Ok(StyleKind::Paragraph),
        Some("character") => Ok(StyleKind::Character),
        Some("table") => Ok(StyleKind::Table),
        Some("numbering") => Ok(StyleKind::Numbering),
        Some(other) => Err(other.to_owned()),
    };
    let mut invalid: Vec<(String, String)> = Vec::new();
    let mut on = |attribute| {
        on_off_attribute(element, names, attribute, &mut |_, attribute, value| {
            invalid.push((attribute.into(), value.into()));
        })
        .unwrap_or(false)
    };
    let child = |local| {
        element
            .children_through_alternates(names.mc)
            .find(|child| child.is(w, local))
            .and_then(|child| child.attribute(w, "val"))
            .map(Into::into)
    };
    let name: Option<Box<str>> = child("name");
    // A style without a w:styleId, or with an empty one, has its w:name as its id. Word
    // keeps such a style, and gives it to the paragraph of
    // word-rules/E-style-id-missing.docx whose w:pStyle writes its name, not to the one
    // that writes the name without its spaces (#691); it saves the style with an id made
    // of the name. ECMA-376 Part 1, §17.7.4.17 makes w:styleId optional and does not say
    // how other content names such a style. Taking an empty id as none is our choice by
    // the same rule: Word saves the two styles of word-rules/E-style-id-repeated.docx
    // whose id is empty as it saves one without, and gives the paragraph that names the
    // empty id no style (case 02). A style with neither cannot be named and is left out.
    let id = element
        .attribute(w, "styleId")
        .filter(|id| !id.is_empty())
        .map(Box::<str>::from)
        .or_else(|| name.clone().filter(|name| !name.is_empty()));
    let data = id.as_ref().map(|id| StyleData {
        kind: *kind.as_ref().unwrap_or(&StyleKind::Paragraph),
        id: std::sync::Arc::from(id.as_ref()),
        name,
        based_on: child("basedOn"),
        next: child("next"),
        link: child("link"),
        is_default: on("default"),
        is_custom: on("customStyle"),
        element: span,
    });
    for (attribute, value) in invalid {
        c.diagnose(offset, DiagnosticKind::InvalidValue, || {
            format!(
                "w:style w:{attribute}=\"{}\" is not valid; it is read as off",
                shorten(&value)
            )
        });
    }
    if let Err(other) = kind {
        c.diagnose(offset, DiagnosticKind::InvalidValue, || {
            format!(
                "w:style w:type=\"{}\" is not valid; the style is read as a paragraph style",
                shorten(&other)
            )
        });
    }
    let Some(data) = data else {
        c.diagnose(offset, DiagnosticKind::UnexpectedContent, || {
            "a w:style without a w:styleId or a w:name is ignored".into()
        });
        return;
    };
    let styles = &mut c.document.styles;
    let index = styles.styles.len();
    // Of several styles of a kind with one id, the last is the one the id names, as in
    // Word, where ECMA-376 Part 1, §17.7.4.17 keeps the id for the first (`ById`, #690).
    let repeated = styles
        .by_id
        .entry(Box::from(&*data.id))
        .or_default()
        .add(data.kind, index);
    if repeated {
        let id = data.id.clone();
        c.diagnose(offset, DiagnosticKind::UnexpectedContent, || {
            format!(
                "the style id {} is repeated; a reference takes the last style with it of the kind it names",
                shorten(&id)
            )
        });
    }
    c.document.styles.styles.push(data);
    for (local, which) in [
        ("pPr", Properties::Paragraph),
        ("rPr", Properties::Run),
        ("tblPr", Properties::Table),
        ("trPr", Properties::Row),
        ("tcPr", Properties::Cell),
    ] {
        check_properties(c, names, span, &[local], which, offset);
    }
}

/// Which properties an element holds.
#[derive(Clone, Copy, Debug)]
pub(super) enum Properties {
    Run,
    Paragraph,
    /// `w:tblPr` or `w:tblPrEx`.
    Table,
    Row,
    Cell,
}

/// Reports the values that are not valid in the property element found by following
/// `path` down from `span`, as diagnostics at `offset`.
pub(super) fn check_properties(
    c: &mut Capture<'_, '_, '_>,
    names: &Names,
    span: Span,
    path: &[&str],
    which: Properties,
    offset: usize,
) {
    c.check(span, offset, |element, report| {
        let mut element = Some(element);
        for local in path {
            element = element.and_then(|parent| {
                parent
                    .children_through_alternates(names.mc)
                    .find(|child| child.is(&names.w, local))
            });
        }
        let Some(element) = element else {
            return;
        };
        match which {
            Properties::Run => drop(run_properties(element, names, report)),
            Properties::Paragraph => drop(paragraph_properties(element, names, report)),
            Properties::Table => drop(table_properties(element, names, report)),
            Properties::Row => drop(row_properties(element, names, report)),
            Properties::Cell => drop(cell_properties(element, names, report)),
        }
    });
}
