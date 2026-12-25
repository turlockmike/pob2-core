//! Minimal, panic-free XML element tree (read with quick-xml, written by hand) used by the PoB2
//! XML importer/exporter. Comments, processing instructions and the doctype are skipped;
//! whitespace-only text is dropped (PoB pretty-prints its saves), other text is kept verbatim.

use crate::doc::{XmlElement, XmlNode};
use crate::error::ImportError;
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use std::borrow::Cow;

/// Deeper nesting is rejected (no PoB save comes close; protects recursion in Drop/write).
pub const MAX_DEPTH: usize = 256;

/// XML 1.0 §2.11 End-of-Line Handling: translate literal `\r\n` and standalone `\r` to `\n`
/// before parsing so CRLF files (e.g. Windows git checkouts or Windows-saved PoB2 builds with
/// multiline quest-reward attributes) produce the exact same values as LF files, while explicit
/// `&#13;` character references remain intact. Zero-copy when no `\r` is present.
fn normalize_eol(text: &str) -> Cow<'_, str> {
    if !text.contains('\r') {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find('\r') {
        out.push_str(&rest[..i]);
        out.push('\n');
        rest = &rest[i + 1..];
        if let Some(after_lf) = rest.strip_prefix('\n') {
            rest = after_lf;
        }
    }
    out.push_str(rest);
    Cow::Owned(out)
}

fn malformed(msg: impl Into<String>, pos: u64) -> ImportError {
    ImportError::new("import.xml_malformed", "xml", msg).at(format!("byte {pos}"))
}

fn element_from(start: &BytesStart<'_>, pos: u64) -> Result<XmlElement, ImportError> {
    let mut el = XmlElement::new(start.name().as_ref().to_owned());
    for attr in start.attributes() {
        let attr = attr.map_err(|e| malformed(format!("bad attribute: {e}"), pos))?;
        let key = attr.key.as_ref().to_owned();
        // Not `normalized_value`: that turns literal newlines into spaces, and PoB saves multi-line
        // quest rewards in attributes.
        let value = quick_xml::escape::unescape(&attr.value).map_err(|e| malformed(format!("bad attribute value: {e}"), pos))?.into_owned();
        el.attrs.push((key, value));
    }
    Ok(el)
}

/// Parse a complete document and return its single root element.
pub fn parse(text: &str) -> Result<XmlElement, ImportError> {
    let text = normalize_eol(text);
    let mut reader = Reader::from_str(&text);
    reader.config_mut().trim_text(false);
    let mut stack: Vec<XmlElement> = Vec::new();
    let mut root: Option<XmlElement> = None;
    // Still-escaped text run. quick-xml splits text at every `&…;` reference; the pieces are joined
    // before unescaping so whitespace next to a reference is not mistaken for pretty-printing.
    let mut run: Option<(String, u64)> = None;
    loop {
        let pos = reader.buffer_position();
        let ev = reader.read_event().map_err(|e| malformed(format!("{e}"), pos))?;
        match &ev {
            Event::Text(t) => {
                run.get_or_insert_with(|| (String::new(), pos)).0.push_str(t);
                continue;
            }
            Event::GeneralRef(name) => {
                let raw = &mut run.get_or_insert_with(|| (String::new(), pos)).0;
                raw.push('&');
                raw.push_str(name);
                raw.push(';');
                continue;
            }
            _ => {}
        }
        if let Some((raw, at)) = run.take() {
            let s = quick_xml::escape::unescape(&raw).map_err(|e| malformed(format!("bad text: {e}"), at))?;
            push_text(&mut stack, &s, root.is_some(), at)?;
        }
        match ev {
            Event::Start(s) => {
                if root.is_some() {
                    return Err(malformed("content after the root element", pos));
                }
                if stack.len() >= MAX_DEPTH {
                    return Err(malformed(format!("nesting deeper than {MAX_DEPTH}"), pos));
                }
                stack.push(element_from(&s, pos)?);
            }
            Event::Empty(s) => {
                let el = element_from(&s, pos)?;
                match stack.last_mut() {
                    Some(parent) => parent.children.push(XmlNode::Element(el)),
                    None if root.is_none() => root = Some(el),
                    None => return Err(malformed("content after the root element", pos)),
                }
            }
            Event::End(_) => {
                // quick-xml has already checked that the end name matches.
                let el = stack.pop().ok_or_else(|| malformed("unexpected end tag", pos))?;
                match stack.last_mut() {
                    Some(parent) => parent.children.push(XmlNode::Element(el)),
                    None => root = Some(el),
                }
            }
            Event::Text(_) | Event::GeneralRef(_) => {} // Joined into `run` above.
            Event::CData(c) => push_text(&mut stack, &c, root.is_some(), pos)?,
            Event::Comment(_) | Event::Decl(_) | Event::PI(_) | Event::DocType(_) => {}
            Event::Eof => break,
        }
    }
    if let Some(open) = stack.last() {
        return Err(malformed(format!("unclosed element <{}>", open.name), text.len() as u64));
    }
    root.ok_or_else(|| malformed("no root element", 0))
}

fn push_text(stack: &mut [XmlElement], s: &str, after_root: bool, pos: u64) -> Result<(), ImportError> {
    if s.trim().is_empty() {
        return Ok(());
    }
    match stack.last_mut() {
        Some(parent) => {
            if let Some(XmlNode::Text(prev)) = parent.children.last_mut() {
                prev.push_str(s);
            } else {
                parent.children.push(XmlNode::Text(s.to_owned()));
            }
            Ok(())
        }
        None if after_root => Err(malformed("text after the root element", pos)),
        None => Err(malformed("text before the root element", pos)),
    }
}

/// Name of the first element in `text` (skipping declaration, comments, doctype), if the prefix parses.
pub fn root_name(text: &str) -> Result<Option<String>, ImportError> {
    let text = normalize_eol(text);
    let mut reader = Reader::from_str(&text);
    loop {
        let pos = reader.buffer_position();
        match reader.read_event().map_err(|e| malformed(format!("{e}"), pos))? {
            Event::Start(s) | Event::Empty(s) => {
                return Ok(Some(s.name().as_ref().to_owned()));
            }
            Event::Eof => return Ok(None),
            Event::GeneralRef(_) => return Err(malformed("text before the root element", pos)),
            Event::Text(t) if !t.bytes().all(|b| b.is_ascii_whitespace()) => {
                return Err(malformed("text before the root element", pos));
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// Writer
// ---------------------------------------------------------------------------

pub fn escape_attr(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            '\t' => out.push_str("&#9;"),
            c => out.push(c),
        }
    }
}

pub fn escape_text(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => out.push_str("&#13;"),
            c => out.push(c),
        }
    }
}

fn indent(out: &mut String, depth: usize) {
    for _ in 0..depth {
        out.push('\t');
    }
}

/// Write `el` at `depth` (tab indentation). Elements holding text are written inline so the
/// text survives a re-parse unchanged.
pub fn write_element(el: &XmlElement, depth: usize, out: &mut String) {
    indent(out, depth);
    out.push('<');
    out.push_str(&el.name);
    for (k, v) in &el.attrs {
        out.push(' ');
        out.push_str(k);
        out.push_str("=\"");
        escape_attr(v, out);
        out.push('"');
    }
    if el.children.is_empty() {
        out.push_str("/>\n");
        return;
    }
    out.push('>');
    let has_text = el.children.iter().any(|c| matches!(c, XmlNode::Text(_)));
    if has_text {
        for c in &el.children {
            match c {
                XmlNode::Text(t) => escape_text(t, out),
                XmlNode::Element(e) => {
                    let mut s = String::new();
                    write_element(e, 0, &mut s);
                    out.push_str(s.trim_end_matches('\n'));
                }
            }
        }
    } else {
        out.push('\n');
        for c in &el.children {
            if let XmlNode::Element(e) = c {
                write_element(e, depth + 1, out);
            }
        }
        indent(out, depth);
    }
    out.push_str("</");
    out.push_str(&el.name);
    out.push_str(">\n");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_write_round_trip() {
        let src = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!-- c --><Root a=\"1 &amp; 2\" b=\"x&#10;y\">\n\t<Child/>\n\t<Text>line1\nline2 &lt;tag&gt;</Text>\n</Root>\n";
        let root = parse(src).unwrap();
        assert_eq!(root.name, "Root");
        assert_eq!(root.attr("a"), Some("1 & 2"));
        assert_eq!(root.attr("b"), Some("x\ny"));
        assert_eq!(root.elements().count(), 2);
        let mut out = String::new();
        write_element(&root, 0, &mut out);
        assert_eq!(parse(&out).unwrap(), root);
    }

    #[test]
    fn references_keep_surrounding_whitespace_and_attribute_newlines() {
        let root = parse("<R q=\"+5% Life\n+10 Spirit &amp; more\">  &lt; &amp; &#62;\n&quot;x&quot; </R>").unwrap();
        assert_eq!(root.attr("q"), Some("+5% Life\n+10 Spirit & more"));
        assert_eq!(root.children, vec![XmlNode::Text("  < & >\n\"x\" ".into())]);
        assert!(parse("<R>&nope;</R>").is_err());
        assert!(parse("&amp;<R/>").is_err());
        assert!(root_name("&amp;<R/>").is_err());
    }

    #[test]
    fn malformed_inputs_are_errors() {
        for bad in [
            "",
            "<",
            "<a>",
            "<a></b>",
            "<a b=\"1\" b=\"2\"/>",
            "<a/><b/>",
            "text<a/>",
            "<a>&bogus;</a>",
            "<a b=\"unterminated/>",
            "<a><!-- unterminated</a>",
        ] {
            let e = parse(bad).unwrap_err();
            assert_eq!(e.code, "import.xml_malformed", "{bad:?}");
        }
        let deep = "<a>".repeat(MAX_DEPTH + 10);
        assert_eq!(parse(&deep).unwrap_err().code, "import.xml_malformed");
    }

    #[test]
    fn crlf_and_cr_normalize_identically_to_lf() {
        let lf = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<PathOfBuilding2>\n\t<Config>\n\t\t<Input name=\"questAct 2Valley of the TitansMedallion\" string=\"30% increased Charm Charges Gained\n\t+1 Charm Slot\" raw_cr=\"a&#13;b\"/>\n\t</Config>\n\t<Notes>line1\nline2</Notes>\n</PathOfBuilding2>\n";
        let crlf = lf.replace('\n', "\r\n");
        let cr = lf.replace('\n', "\r");
        let parsed_lf = parse(lf).unwrap();
        let parsed_crlf = parse(&crlf).unwrap();
        let parsed_cr = parse(&cr).unwrap();
        assert_eq!(parsed_crlf, parsed_lf, "CRLF XML must parse identically to LF XML");
        assert_eq!(parsed_cr, parsed_lf, "CR XML must parse identically to LF XML");
        let input = parsed_crlf.elements().next().unwrap().elements().next().unwrap();
        assert_eq!(input.attr("string"), Some("30% increased Charm Charges Gained\n\t+1 Charm Slot"));
        assert_eq!(input.attr("raw_cr"), Some("a\rb"), "explicit &#13; character reference is preserved");
    }
}
