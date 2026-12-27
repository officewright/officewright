//! Reads the input as an XML part, following Markup Compatibility, and checks it against
//! roxmltree: both must accept and reject the same documents and read the same elements,
//! attributes, text, comments and processing instructions from them.
#![no_main]

use std::borrow::Cow;

use libfuzzer_sys::fuzz_target;
use officewright_opc::mce::Processor;
use officewright_opc::xml::{Event, Input, NsId};
use officewright_opc::{Error, Limits};
use roxmltree::{Document, NodeType, ParsingOptions};

/// What both parsers read, in document order. Adjacent text is merged, because roxmltree
/// merges text and CDATA sections into one node.
#[derive(Debug, PartialEq)]
enum Node {
    Start {
        namespace: String,
        local: String,
        /// Namespace, local name and value, sorted.
        attributes: Vec<(String, String, String)>,
    },
    End,
    Text(String),
    Comment(String),
    Pi(String, Option<String>),
}

fuzz_target!(|data: &[u8]| {
    check_decoding(data);
    let limits = Limits::new();
    let input = match Input::decode(data) {
        Ok(input) => input,
        Err(_) => {
            // Text officewright cannot decode must not parse as XML either.
            let comparable = std::str::from_utf8(data)
                .ok()
                .filter(|text| !text.starts_with('\u{FEFF}'));
            if let Some(text) = comparable {
                assert!(
                    Document::parse_with_options(text, options()).is_err(),
                    "roxmltree accepts text officewright cannot decode"
                );
            }
            return;
        }
    };
    // roxmltree drops a U+FEFF at the start of its input. After the byte order mark,
    // which Input::decode removes, it is a character, and XML allows none before the
    // root element.
    if input.as_str().starts_with('\u{FEFF}') {
        return;
    }
    compare(&input, &limits);
});

/// Checks that officewright and roxmltree both reject the text of `input`, or read the same
/// from it.
fn compare(input: &Input<'_>, limits: &Limits) {
    let ours = read(input, limits);
    // Limits and the encodings officewright does not read are no reason to compare.
    if matches!(
        ours,
        Err(Error::LimitExceeded { .. } | Error::Unsupported(_))
    ) {
        return;
    }
    let text = spaced_declaration(input.as_str());
    let theirs = Document::parse_with_options(&text, options());
    match (ours, theirs) {
        (Ok(ours), Ok(theirs)) => {
            let mut nodes = Vec::new();
            walk(theirs.root(), &mut nodes);
            // roxmltree takes an attribute p:xmlns for a declaration of the default
            // namespace; Namespaces in XML 1.0, section 3, makes only xmlns and xmlns:p
            // declarations, so officewright reads it as an attribute.
            if ours.iter().any(has_prefixed_xmlns) {
                // roxmltree gives the unprefixed elements in the scope of such an attribute
                // the namespace it names, so the comparison leaves out the namespaces of
                // the elements there and drops the attribute from officewright's side.
                // Attributes keep their namespaces, which roxmltree resolves without the
                // default namespace, and so do elements outside the scope; names, values,
                // text, comments and processing instructions still compare (#102: the
                // whole comparison was skipped before).
                let scope = prefixed_xmlns_scope(&ours);
                assert_eq!(
                    without_scoped_namespaces(ours, &scope, true),
                    without_scoped_namespaces(nodes, &scope, false)
                );
            } else {
                assert_eq!(ours, nodes);
            }
        }
        // Namespaces in XML 1.0, section 3: the prefix xml is bound by definition, so
        // `<xml:a/>` is namespace-well-formed; roxmltree reports an unknown prefix.
        (Ok(_), Err(roxmltree::Error::UnknownNamespace(prefix, _))) if prefix == "xml" => {}
        // roxmltree takes an attribute p:xmlns for a declaration of the default namespace,
        // which may not name the XML or the xmlns namespace (Namespaces in XML 1.0,
        // section 3); for officewright it is an attribute, whose value may be any text.
        // The error must point at such an attribute and name its value.
        (
            Ok(ours),
            Err(
                err @ (roxmltree::Error::UnexpectedXmlUri(at)
                | roxmltree::Error::UnexpectedXmlnsUri(at)),
            ),
        ) if prefixed_xmlns_at(&text, at)
            && ours.iter().any(|node| {
                let uri = match err {
                    roxmltree::Error::UnexpectedXmlUri(_) => RESERVED_URIS[0],
                    _ => RESERVED_URIS[1],
                };
                matches!(node, Node::Start { attributes, .. } if attributes.iter().any(|attribute| {
                    is_prefixed_xmlns(attribute) && attribute.2 == uri
                }))
            }) =>
        {
            compare_renamed(input, limits);
        }
        // For the same reason roxmltree finds the default namespace declared twice in a start
        // tag with such an attribute next to xmlns, or with two of them
        // (RazrFalcon/roxmltree#188).
        (Ok(ours), Err(roxmltree::Error::DuplicatedNamespace(prefix, _)))
            if prefix.is_empty() && ours.iter().any(has_prefixed_xmlns) =>
        {
            compare_renamed(input, limits);
        }
        (Ok(ours), Err(err)) => {
            panic!("roxmltree rejects ({err}) what officewright reads as {ours:?}")
        }
        (Err(err), Ok(_)) if rejected_on_purpose(input.as_str(), &err) => {}
        (Err(err), Ok(_)) => panic!("officewright rejects ({err}) what roxmltree accepts"),
        // roxmltree rejects the text for the namespace a p:xmlns declares to it, which says
        // nothing of officewright's reason: officewright must reject it with that attribute
        // renamed too.
        (
            Err(err),
            Err(
                roxmltree::Error::DuplicatedNamespace(_, _)
                | roxmltree::Error::UnexpectedXmlUri(_)
                | roxmltree::Error::UnexpectedXmlnsUri(_),
            ),
        ) => {
            let renamed = without_prefixed_xmlns(input.as_str());
            assert!(
                renamed == input.as_str() || read(&decoded(&renamed), limits).is_err(),
                "officewright rejects ({err}) what it reads as {renamed:?} with other names"
            );
        }
        (Err(_), Err(_)) => {}
    }
}

/// Compares what both parsers read from `input`, which officewright accepts, with every
/// attribute `p:xmlns` in it renamed: to roxmltree too they are then plain attributes.
/// Officewright must accept the document still, and a default namespace declared twice,
/// which the change leaves alone, makes roxmltree reject it.
fn compare_renamed(input: &Input<'_>, limits: &Limits) {
    let renamed = without_prefixed_xmlns(input.as_str());
    let renamed = decoded(&renamed);
    if let Err(err) = read(&renamed, limits) {
        panic!(
            "officewright rejects ({err}) {:?}, which it reads with other names",
            renamed.as_str()
        );
    }
    compare(&renamed, limits);
}

fn decoded(text: &str) -> Input<'_> {
    Input::decode(text.as_bytes())
        .unwrap_or_else(|err| panic!("officewright cannot decode {text:?}: {err}"))
}

/// `text` with another local name, one that is not in it, for every attribute `p:xmlns`: a
/// `:xmlns` before an equals sign and a quote. The declaration `xmlns:xmlns` keeps its name.
fn without_prefixed_xmlns(text: &str) -> String {
    let space = [' ', '\t', '\n'];
    let name = (0_usize..)
        .map(|n| format!(":x{n}"))
        .find(|name| !text.contains(name.as_str()))
        .expect("a text of finite length lacks one of the names");
    let mut renamed = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once(":xmlns") {
        renamed.push_str(before);
        let attribute = after
            .trim_start_matches(space)
            .strip_prefix('=')
            .is_some_and(|value| value.trim_start_matches(space).starts_with(['"', '\'']));
        let declaration = before
            .strip_suffix("xmlns")
            .is_some_and(|tag| tag.ends_with(space));
        renamed.push_str(if attribute && !declaration {
            &name
        } else {
            ":xmlns"
        });
        rest = after;
    }
    renamed.push_str(rest);
    renamed
}

/// `text` with a space for a tab or a line feed right after `<?xml`: production 24 allows
/// any whitespace there, but roxmltree 0.21.3 takes only a space (RazrFalcon/roxmltree#182).
fn spaced_declaration(text: &str) -> Cow<'_, str> {
    match text
        .strip_prefix("<?xml")
        .and_then(|rest| rest.strip_prefix(['\t', '\n']))
    {
        Some(rest) => Cow::Owned(format!("<?xml {rest}")),
        None => Cow::Borrowed(text),
    }
}

/// Whether officewright rejects the text where roxmltree accepts it, and rightly so: a
/// rule of XML 1.0 or of Namespaces in XML 1.0 that roxmltree does not check. (Both
/// reject every document type declaration.)
fn rejected_on_purpose(text: &str, err: &Error) -> bool {
    let Error::Xml {
        line,
        column,
        message,
        ..
    } = err
    else {
        return false;
    };
    // Production 16: a processing instruction target is followed by whitespace or `?>`;
    // roxmltree reads `<?version="1.0"?>`.
    if message == "expected whitespace after a processing instruction target" {
        return true;
    }
    // Namespaces in XML 1.0, section 7: names are QNames and processing instruction
    // targets have no colon; roxmltree reads `<:a>`, `<a :b="1">` and `<?:a?>`.
    if message == "expected a name" && char_at(text, *line, *column) == Some(':') {
        return true;
    }
    // For the same reason officewright ends the target `xml:b` before its colon, at the
    // reserved target `xml` (production 17), where roxmltree reads the name `xml:b`.
    let reserved_target = message == DECLARATION_ELSEWHERE;
    if reserved_target && char_at(text, *line, *column + 5) == Some(':') {
        return true;
    }
    // XML 1.0, section 3.1, Unique Att Spec: roxmltree does not record that the prefix xml is
    // declared, as it may be with its own namespace, so it does not find it declared twice.
    if message.starts_with("duplicate attribute xmlns:xml in <") {
        return true;
    }
    // Namespaces in XML 1.0, section 5, Prefix Declared: the prefix of an attribute p:xmlns
    // must be declared like any other; roxmltree takes such an attribute for a declaration
    // of the default namespace and never looks its prefix up. The error points at the
    // start tag that holds it, and cuts the prefix to 64 characters.
    let undeclared = message
        .strip_prefix("undeclared namespace prefix ")
        .and_then(|rest| rest.split_once(" in <"))
        .map(|(prefix, _)| prefix);
    if undeclared.is_some_and(|prefix| {
        attribute_names(text, *line, *column)
            .into_iter()
            .any(|name| {
                name.strip_suffix(":xmlns")
                    .is_some_and(|own| short(own) == prefix)
            })
    }) {
        return true;
    }
    // Namespaces in XML 1.0, section 3: the prefix xmlns must not be declared;
    // roxmltree reads `xmlns:xmlns="urn:a"`.
    if message == "the prefix xmlns cannot be declared" {
        return true;
    }
    // Namespaces in XML 1.0, section 3, No Prefix Undeclaring; roxmltree reads
    // `xmlns:r=""`, which only XML 1.1 allows.
    if message.ends_with("cannot be undeclared") {
        return true;
    }
    // Productions 23 to 32: roxmltree does not check the grammar of the XML
    // declaration, such as `version="0.0"`.
    let Some(after) = text.strip_prefix("<?xml") else {
        return false;
    };
    // But that it is a declaration, for the whitespace after `<?xml`, both must see, and
    // that `<?xmlfoo?>` is none.
    if reserved_target || !after.starts_with([' ', '\t', '\n']) {
        return false;
    }
    let declaration = text.find("?>").map_or(text, |end| &text[..end + 2]);
    let end_line = declaration.matches('\n').count() as u64 + 1;
    let end_column = declaration
        .rsplit('\n')
        .next()
        .unwrap_or_default()
        .chars()
        .count() as u64;
    (*line, *column) <= (end_line, end_column)
}

/// What officewright says of a processing instruction whose target is `xml` in any case,
/// where no XML declaration may be.
const DECLARATION_ELSEWHERE: &str =
    "an xml declaration is allowed only at the start of the document";

fn char_at(text: &str, line: u64, column: u64) -> Option<char> {
    text.get(offset(text, line, column)?..)?.chars().next()
}

/// The byte offset of a line and column as officewright counts them: lines end at `\n`,
/// columns count characters, both from 1.
fn offset(text: &str, line: u64, column: u64) -> Option<usize> {
    let line_index = usize::try_from(line).ok()?.checked_sub(1)?;
    let start: usize = text
        .split('\n')
        .take(line_index)
        .map(|line| line.len() + 1)
        .sum();
    let line = text.get(start..)?.split('\n').next()?;
    let (within, _) = line
        .char_indices()
        .nth(usize::try_from(column).ok()?.checked_sub(1)?)?;
    Some(start + within)
}

/// The names of the attributes of the start tag at a line and column of the text. Only
/// called on text roxmltree read, so the tag is well formed.
fn attribute_names(text: &str, line: u64, column: u64) -> Vec<&str> {
    let mut names = Vec::new();
    let Some(mut rest) = offset(text, line, column)
        .and_then(|start| text.get(start..))
        .and_then(|tag| tag.strip_prefix('<'))
    else {
        return names;
    };
    let space = |c: char| matches!(c, ' ' | '\t' | '\r' | '\n');
    rest = rest.trim_start_matches(|c: char| !space(c) && c != '/' && c != '>');
    loop {
        rest = rest.trim_start_matches(space);
        if rest.starts_with(['/', '>']) {
            return names;
        }
        let Some((name, value)) = rest.split_once('=') else {
            return names;
        };
        names.push(name.trim_end_matches(space));
        let value = value.trim_start_matches(space);
        let Some(quote) = value.chars().next() else {
            return names;
        };
        let Some((_, after)) = value[quote.len_utf8()..].split_once(quote) else {
            return names;
        };
        rest = after;
    }
}

/// What officewright's messages keep of a name: at most 64 characters, then `…`.
fn short(text: &str) -> String {
    match text.char_indices().nth(64) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

fn options<'a>() -> ParsingOptions<'a> {
    ParsingOptions {
        allow_dtd: false,
        ..ParsingOptions::default()
    }
}

fn read(input: &Input<'_>, limits: &Limits) -> Result<Vec<Node>, Error> {
    let mut reader = input.reader(limits);
    let mut mce = Processor::new(&mut reader);
    let understood = reader.intern("urn:understood");
    mce.understand(understood);
    let mut nodes = Vec::new();
    while let Some(event) = reader.read_event()? {
        match event {
            Event::Start(tag) => {
                // Markup Compatibility errors are not XML errors, which is all roxmltree
                // checks, so they only must not panic.
                if mce.start(&reader, &tag).is_ok() {
                    for attribute in tag.attributes() {
                        let _ = mce.attribute(attribute.name());
                    }
                    if tag.name().local() == "Choice" {
                        let _ = mce.is_selectable(&reader, &tag);
                    }
                }
                let namespace =
                    |ns: Option<NsId>| ns.map_or("", |ns| reader.namespace_uri(ns)).to_owned();
                let mut attributes: Vec<_> = tag
                    .attributes()
                    .iter()
                    .map(|attribute| {
                        (
                            namespace(attribute.name().namespace()),
                            attribute.name().local().to_owned(),
                            attribute.value().to_owned(),
                        )
                    })
                    .collect();
                attributes.sort();
                nodes.push(Node::Start {
                    namespace: namespace(tag.name().namespace()),
                    local: tag.name().local().to_owned(),
                    attributes,
                });
            }
            Event::End(_) => {
                mce.end();
                nodes.push(Node::End);
            }
            Event::Text(text) => push_text(&mut nodes, &text),
            Event::Comment(comment) => nodes.push(Node::Comment(comment.to_owned())),
            Event::ProcessingInstruction(pi) => nodes.push(Node::Pi(
                pi.target().to_owned(),
                Some(pi.data())
                    .filter(|data| !data.is_empty())
                    .map(str::to_owned),
            )),
            _ => {}
        }
    }
    Ok(nodes)
}

/// The namespaces of XML (bound to the prefix xml) and of namespace declarations.
const RESERVED_URIS: [&str; 2] = [
    "http://www.w3.org/XML/1998/namespace",
    "http://www.w3.org/2000/xmlns/",
];

/// Whether an attribute is a `p:xmlns`: one named xmlns with a namespace.
fn is_prefixed_xmlns((namespace, local, _): &(String, String, String)) -> bool {
    !namespace.is_empty() && local == "xmlns"
}

/// Whether a node is a start tag with an attribute `p:xmlns`.
fn has_prefixed_xmlns(node: &Node) -> bool {
    matches!(node, Node::Start { attributes, .. } if attributes.iter().any(is_prefixed_xmlns))
}

/// Whether the text at roxmltree's position `at` starts with an attribute `p:xmlns`, not
/// the declaration `xmlns:xmlns`.
fn prefixed_xmlns_at(text: &str, at: roxmltree::TextPos) -> bool {
    let Some(rest) =
        offset(text, u64::from(at.row), u64::from(at.col)).and_then(|start| text.get(start..))
    else {
        return false;
    };
    let name = rest
        .split([' ', '\t', '\r', '\n', '='])
        .next()
        .unwrap_or_default();
    name.split_once(':')
        .is_some_and(|(prefix, local)| !prefix.is_empty() && prefix != "xmlns" && local == "xmlns")
}

/// For each of officewright's `nodes`, whether it is the start of an element in the scope
/// of an attribute `p:xmlns`: one that has such an attribute, or whose ancestor has.
fn prefixed_xmlns_scope(nodes: &[Node]) -> Vec<bool> {
    let mut open = Vec::new();
    nodes
        .iter()
        .map(|node| match node {
            Node::Start { attributes, .. } => {
                let inside = open.last().copied().unwrap_or(false)
                    || attributes.iter().any(is_prefixed_xmlns);
                open.push(inside);
                inside
            }
            Node::End => {
                open.pop();
                false
            }
            _ => false,
        })
        .collect()
}

/// `nodes` without the namespaces of the elements whose starts `scope` marks, and without
/// the attributes `p:xmlns` when `drop_prefixed_xmlns`, for a document in which roxmltree
/// reads such an attribute as a declaration of the default namespace. Both parsers give
/// the same nodes in the same order but for that, so officewright's scope marks
/// roxmltree's nodes too; where they differ otherwise, the comparison fails anyway.
fn without_scoped_namespaces(
    nodes: Vec<Node>,
    scope: &[bool],
    drop_prefixed_xmlns: bool,
) -> Vec<Node> {
    nodes
        .into_iter()
        .enumerate()
        .map(|(n, node)| match node {
            Node::Start {
                namespace,
                local,
                attributes,
            } => {
                let attributes: Vec<_> = attributes
                    .into_iter()
                    .filter(|attribute| !(drop_prefixed_xmlns && is_prefixed_xmlns(attribute)))
                    .collect();
                let namespace = if scope.get(n).copied().unwrap_or(false) {
                    String::new()
                } else {
                    namespace
                };
                Node::Start {
                    namespace,
                    local,
                    attributes,
                }
            }
            other => other,
        })
        .collect()
}

/// Walks roxmltree's tree; only called when officewright read the document, so its depth
/// is within officewright's limit.
fn walk(node: roxmltree::Node<'_, '_>, nodes: &mut Vec<Node>) {
    for child in node.children() {
        match child.node_type() {
            NodeType::Element => {
                let mut attributes: Vec<_> = child
                    .attributes()
                    .map(|attribute| {
                        (
                            attribute.namespace().unwrap_or_default().to_owned(),
                            attribute.name().to_owned(),
                            attribute.value().to_owned(),
                        )
                    })
                    .collect();
                attributes.sort();
                nodes.push(Node::Start {
                    namespace: child.tag_name().namespace().unwrap_or_default().to_owned(),
                    local: child.tag_name().name().to_owned(),
                    attributes,
                });
                walk(child, nodes);
                nodes.push(Node::End);
            }
            NodeType::Text => push_text(nodes, child.text().unwrap_or_default()),
            NodeType::Comment => {
                nodes.push(Node::Comment(child.text().unwrap_or_default().to_owned()))
            }
            NodeType::PI => {
                if let Some(pi) = child.pi() {
                    nodes.push(Node::Pi(
                        pi.target.to_owned(),
                        pi.value
                            .filter(|value| !value.is_empty())
                            .map(str::to_owned),
                    ));
                }
            }
            NodeType::Root => {}
        }
    }
}

fn push_text(nodes: &mut Vec<Node>, text: &str) {
    match nodes.last_mut() {
        Some(Node::Text(previous)) => previous.push_str(text),
        _ => nodes.push(Node::Text(text.to_owned())),
    }
}

/// The decoding has no oracle in roxmltree, which reads the text `Input::decode` gives
/// (#259). Every input is decoded here as well, with the standard library and XML 1.0's
/// rules: as UTF-16 where `Input::decode` should take it so (a byte order mark, or `<?`
/// in either order of bytes), else as UTF-8 after an optional byte order mark; then
/// section 2.11 (CR LF and a lone CR become LF) and section 2.2 (the characters XML
/// allows). `Input::decode` must give the same text, or fail exactly when this decoding
/// fails, so a decoder that takes too much as UTF-16 fails too (review of #387).
fn check_decoding(data: &[u8]) {
    let utf16 = |units: &[u8], little: bool| {
        units
            .len()
            .is_multiple_of(2)
            .then(|| {
                let units: Vec<u16> = units
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&pair| {
                        if little {
                            u16::from_le_bytes(pair)
                        } else {
                            u16::from_be_bytes(pair)
                        }
                    })
                    .collect();
                String::from_utf16(&units).ok()
            })
            .flatten()
    };
    let decoded = match data {
        [0xFF, 0xFE, rest @ ..] => utf16(rest, true),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, false),
        [0x3C, 0x00, 0x3F, 0x00, ..] => utf16(data, true),
        [0x00, 0x3C, 0x00, 0x3F, ..] => utf16(data, false),
        _ => {
            let text = data.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(data);
            std::str::from_utf8(text).ok().map(str::to_owned)
        }
    };
    let expected = decoded
        .map(|text| text.replace("\r\n", "\n").replace('\r', "\n"))
        .filter(|text| text.chars().all(is_xml_char));
    match (Input::decode(data), expected) {
        (Ok(input), Some(expected)) => assert_eq!(input.as_str(), expected),
        (Err(_), None) => {}
        (Ok(input), None) => panic!(
            "officewright decodes {:?}, the standard library does not",
            input.as_str()
        ),
        (Err(err), Some(expected)) => panic!("officewright refuses {expected:?}: {err}"),
    }
}

/// XML 1.0, section 2.2, production 2.
fn is_xml_char(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..)
}
