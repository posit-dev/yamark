//! Source-level YAML indicators, scalar boundaries, properties, and preservation checks.

use super::simple::strip_newline;
use crate::core::directives::DirectiveTargetKind;
use crate::core::source::{SourceBuffer, Span};
use crate::core::yaml_model::{YamlBlockChomp, YamlBlockScalarHeader, YamlScalarStyle};
use crate::core::yaml_scan::{YamlLineScan, anchor_or_alias_token_end, tag_token_end};
use crate::diagnostic::YamarkError;
use memchr::{memchr, memchr2};

pub(super) fn yaml_scan_has_active_fmt_directive(
    source: &SourceBuffer,
    scan: &YamlLineScan,
) -> bool {
    let mut block_scalar_indent = None::<usize>;
    for line in &scan.lines {
        let text = source.slice(line.content);
        if let Some(indent) = block_scalar_indent {
            if yaml_line_is_block_scalar_body(text, line.indent, indent) {
                continue;
            }
            block_scalar_indent = None;
        }
        if yaml_line_has_fmt_directive_comment(text) {
            return true;
        }
        if line.scalar.is_some_and(|scalar| {
            scalar.kind == crate::core::yaml_scan::YamlScalarTokenKind::BlockScalarHeader
        }) {
            block_scalar_indent = Some(line.indent);
        }
    }
    false
}

pub(super) fn yaml_scan_has_unsupported_preserve_syntax(
    source: &SourceBuffer,
    scan: &YamlLineScan,
) -> bool {
    let mut line = scan.start_line;
    while line < scan.end_line {
        let text = source.line_text(line);
        if let Some(marker) = document_marker_line_info(text)
            && document_marker_inline_content_requires_preservation(text, marker)
        {
            return true;
        }
        if let Some(block) = block_scalar_at(source, line, scan.end_line) {
            line = source.line_at_byte(block.full.end.saturating_sub(1)) + 1;
            continue;
        }
        let quoted_block = supported_quoted_scalar_block_at(source, line, scan.end_line);
        if unsupported_yaml_line_syntax(source, line, scan.end_line, quoted_block.is_some()) {
            return true;
        }
        if let Some(block) = quoted_block {
            line = source.line_at_byte(block.full.end.saturating_sub(1)) + 1;
            continue;
        }
        line += 1;
    }
    false
}

pub(super) fn yaml_scan_has_tab_indentation(source: &SourceBuffer, scan: &YamlLineScan) -> bool {
    let mut line = scan.start_line;
    while line < scan.end_line {
        if tab_in_indentation(source.line_text(line)).is_some() {
            return true;
        }
        if let Some(block) = block_scalar_at(source, line, scan.end_line) {
            let body_indent = block
                .header_info
                .indent
                .map(|indent| block.header_info.base_indent + indent as usize)
                .or_else(|| {
                    super::block_scalar::block_scalar_body_indent(source.slice(block.body))
                });
            let end = source.line_at_byte(block.full.end.saturating_sub(1)) + 1;
            // A tab after the scalar's required spaces is content. A tab before
            // that boundary is still unsupported YAML indentation.
            for body_line in line + 1..end {
                if let Some(column) = tab_in_indentation(source.line_text(body_line))
                    && body_indent.is_none_or(|indent| {
                        column < indent || indent <= block.header_info.base_indent
                    })
                {
                    return true;
                }
            }
            line = end;
        } else {
            line += 1;
        }
    }
    false
}

fn unsupported_yaml_line_syntax(
    source: &SourceBuffer,
    line: usize,
    end: usize,
    supported_multiline_quote: bool,
) -> bool {
    let text = source.line_text(line);
    let (body, _) = strip_newline(text);
    let trimmed = body
        .strip_prefix('\u{feff}')
        .unwrap_or(body)
        .trim_ascii_start();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return false;
    }
    if single_line_flow_value_needs_no_preserve_check(text) {
        return false;
    }
    if trimmed.starts_with('%') || unsupported_multiline_flow_collection(source, line, end) {
        return true;
    }
    if !supported_multiline_quote && line_starts_unclosed_quoted_scalar(text) {
        return true;
    }

    let indent = indentation(text);
    if trimmed.starts_with(':') && explicit_value_line(text, indent).is_none() {
        return true;
    }
    if explicit_key_line(text, indent).is_some() {
        return explicit_key_has_unsupported_multiline_key(source, line, end, indent);
    }
    if trimmed.starts_with(['&', '!'])
        && (mapping_colon_at(text, indent).is_some()
            || property_only_line_requires_preservation(trimmed))
    {
        return true;
    }
    if trimmed.starts_with('*') && mapping_colon_at(text, indent).is_some() {
        return true;
    }
    if mapping_value_has_unsupported_property_token(text, indent) {
        return true;
    }
    if unsupported_plain_mapping_key_line(text, indent) {
        return true;
    }
    if unsupported_sequence_entry_line(text, indent) {
        return true;
    }
    false
}

fn single_line_flow_value_needs_no_preserve_check(text: &str) -> bool {
    let Some(collection_start) = first_flow_opener(text) else {
        return false;
    };
    !(text[..collection_start].contains("&:") || text[..collection_start].contains("*:"))
        && flow_collection_closes_at_line_end(text, collection_start)
}

fn first_flow_opener(text: &str) -> Option<usize> {
    text.as_bytes()
        .iter()
        .position(|byte| matches!(byte, b'[' | b'{'))
}

fn unsupported_multiline_flow_collection(source: &SourceBuffer, line: usize, end: usize) -> bool {
    let text = source.line_text(line);
    let Some(value_start) = line_flow_value_start(text) else {
        return false;
    };
    let collection_start = node_properties_content_start(text, value_start);
    if flow_collection_closes_at_line_end(text, collection_start) {
        return false;
    }
    let Some(FlowCollectionScan::Complete(block)) = flow_collection_block_from_value(
        source,
        line,
        end,
        value_start,
        source.lines[line].full.start(),
    ) else {
        return false;
    };
    if source.line_at_byte(block.collection.end.saturating_sub(1)) == line {
        return false;
    }
    let collection = source.slice(block.collection);
    collection.contains("\n?")
        || collection.contains("\n:")
        || collection.contains(" : ")
        || collection.contains("::")
        || collection.contains('#')
        || flow_collection_contains_multiline_quote(collection)
}

fn flow_collection_closes_at_line_end(text: &str, collection_start: usize) -> bool {
    let close = match text.as_bytes().get(collection_start) {
        Some(b'[') => b']',
        Some(b'{') => b'}',
        _ => return false,
    };
    let comment_start = find_trailing_comment(text, collection_start).unwrap_or(text.len());
    let value_end = trim_end_before(text, collection_start, comment_start);
    value_end > collection_start && text.as_bytes().get(value_end - 1) == Some(&close)
}

fn document_marker_inline_content_requires_preservation(
    text: &str,
    marker: DocumentMarkerLine,
) -> bool {
    let Some(content_start) = marker.inline_content_start else {
        return false;
    };
    text[content_start..]
        .trim_ascii_start()
        .starts_with(['|', '>'])
}

fn explicit_key_has_unsupported_multiline_key(
    source: &SourceBuffer,
    line: usize,
    end: usize,
    indent: usize,
) -> bool {
    let mut next = line + 1;
    while next < end {
        let next_text = source.line_text(next);
        let next_trimmed = next_text.trim_ascii_start();
        if next_trimmed.is_empty() || next_trimmed.starts_with('#') {
            next += 1;
            continue;
        }
        return explicit_value_line(next_text, indent).is_none();
    }
    false
}

fn property_only_line_requires_preservation(trimmed: &str) -> bool {
    // A comment does not end the node. Its tag or anchor still applies to
    // the following line, which cannot safely be formatted on its own.
    let content = &trimmed[node_properties_content_start(trimmed, 0)..];
    content.is_empty() || content.starts_with('#')
}

fn mapping_value_has_unsupported_property_token(text: &str, indent: usize) -> bool {
    let Some(colon) = mapping_colon_at(text, indent) else {
        return false;
    };
    let value_start = skip_ascii_whitespace(text, colon + 1);
    let token_end = text[value_start..]
        .find(char::is_whitespace)
        .map_or(text.len(), |offset| value_start + offset);
    let token = &text[value_start..token_end];
    matches!(token.as_bytes().first(), Some(b'&' | b'*')) && token[1..].contains(':')
}

pub(super) fn starts_with_colon_name(value: &str) -> bool {
    let bytes = value.as_bytes();
    matches!(bytes.first(), Some(b'&' | b'*'))
        && value[..anchor_or_alias_token_end(bytes, 0)].contains(':')
}

fn unsupported_plain_mapping_key_line(text: &str, indent: usize) -> bool {
    if sequence_line(text, indent).is_some()
        || explicit_key_line(text, indent).is_some()
        || explicit_value_line(text, indent).is_some()
        || mapping_colon_at(text, indent).is_some()
    {
        return false;
    }
    text[indent..].contains(": ")
}

pub(super) fn sequence_entry_value_start(text: &str, indent: usize) -> Option<usize> {
    let marker = sequence_line(text, indent)?;
    let mut value_start = skip_ascii_whitespace(text, marker + 1);
    while let Some(marker) = compact_sequence_marker_at(text, value_start) {
        value_start = skip_ascii_whitespace(text, marker + 1);
    }
    (value_start < text.len()).then_some(value_start)
}

fn unsupported_sequence_entry_line(text: &str, indent: usize) -> bool {
    let Some(value_start) = sequence_entry_value_start(text, indent) else {
        return false;
    };
    let value = &text[value_start..];
    if value.starts_with(['[', '{']) {
        return false;
    }
    if let Some(rest) = value.strip_prefix('?') {
        let rest = rest.trim_ascii_start();
        return !rest.starts_with(['[', '{']);
    }
    if !value.contains(": ") {
        return false;
    }
    // Neither a final colon in a name nor a colon in a trailing comment
    // is a key separator. A collection after a property can have quoted hashes.
    let content_start = if value.starts_with('*') {
        anchor_or_alias_token_end(value.as_bytes(), 0)
    } else {
        node_properties_content_start(value, 0)
    };
    let comment = match value.as_bytes().get(content_start) {
        Some(b'\'' | b'"') => return false,
        Some(b'[' | b'{') => find_trailing_comment(value, content_start),
        _ => plain_scalar_comment_start(value),
    };
    let value = &value[..comment.unwrap_or(value.len())];
    if value.starts_with(['&', '!']) && value.contains(" : ") {
        return true;
    }
    value[content_start..].contains(": ") && mapping_colon_from(value, 0).is_none()
}

// An implicit key fits on one line. A separator after the outer brace
// can make opener repair change the key into a value. Only use this check
// to retain the original output, leaving parsing and directives alone.
pub(super) fn starts_with_braced_mapping_key(value: &str) -> bool {
    if !value.starts_with('{')
        || !value
            .split('}')
            .skip(1)
            .any(|tail| tail.trim_ascii_start().starts_with(':'))
    {
        return false;
    }
    let Some(scan) = scan_flow_collection(value) else {
        return false;
    };
    explicit_indicator_at(value, skip_ascii_whitespace(value, scan.end), b':').is_some()
}

pub(super) fn name_has_punctuation(token: &str) -> bool {
    token[1..].chars().any(|ch| !ch.is_alphanumeric())
}

pub(super) fn flow_names_require_preservation(text: &str) -> bool {
    text.starts_with(['[', '{'])
        && text.contains(['*', '&'])
        && scan_flow_collection(text).is_some_and(|scan| scan.preserve_names)
}

struct FlowBounds {
    end: usize,
    preserve_names: bool,
    multiline_quote: bool,
}

fn scan_flow_collection(value: &str) -> Option<FlowBounds> {
    let mut preserve_names = false;
    let mut multiline_quote = false;
    // A quote opens a scalar at a node boundary, but stays plain in O'Brien.
    // Only a quoted or collection key can have an adjacent value.
    #[derive(PartialEq)]
    enum Position {
        NodeStart,
        Plain,
        AfterQuoteOrCollection,
    }
    let mut depth = 1;
    let mut position = Position::NodeStart;
    let mut pos = 1;
    while let Some(&byte) = value.as_bytes().get(pos) {
        let adjacent_value = position == Position::AfterQuoteOrCollection;
        match byte {
            b'\'' | b'"' if position == Position::NodeStart => {
                let close = quoted_scalar_close(value, pos, byte)?;
                multiline_quote |= value[pos..close].contains(['\r', '\n']);
                pos = close;
                position = Position::AfterQuoteOrCollection;
            }
            b'&' | b'*' if position == Position::NodeStart => {
                let end = anchor_or_alias_token_end(value.as_bytes(), pos);
                preserve_names |= name_has_punctuation(&value[pos..end]);
                pos = end;
                continue;
            }
            b'!' if position == Position::NodeStart => {
                pos = tag_token_end(value.as_bytes(), pos);
                continue;
            }
            b'#' if block_comment_can_start(value, 0, pos)
                || value[..pos].ends_with(['\r', '\n']) =>
            {
                pos += memchr2(b'\r', b'\n', &value.as_bytes()[pos..])?;
                continue;
            }
            b'{' | b'[' => {
                depth += 1;
                position = Position::NodeStart;
            }
            b'}' | b']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(FlowBounds {
                        end: pos + 1,
                        preserve_names,
                        multiline_quote,
                    });
                }
                position = Position::AfterQuoteOrCollection;
            }
            b',' => position = Position::NodeStart,
            b':' if flow_colon_is_value_indicator(value, pos, adjacent_value) => {
                position = Position::NodeStart;
            }
            b'?' if position == Position::NodeStart
                && explicit_indicator_at(value, pos, b'?').is_some() => {}
            _ if !byte.is_ascii_whitespace() => position = Position::Plain,
            _ => {}
        }
        pos += 1;
    }
    None
}

fn line_starts_unclosed_quoted_scalar(text: &str) -> bool {
    let indent = indentation(text);
    let start = line_value_after_marker(text, indent).unwrap_or(indent);
    if comment_before_value(text, start) {
        return false;
    }
    let end = find_trailing_comment(text, start).unwrap_or(text.len());
    let start = node_properties_content_start(&text[..end], start);
    let Some(quote @ (b'\'' | b'"')) = text.as_bytes().get(start).copied() else {
        return false;
    };
    quoted_scalar_close(&text[..end], start, quote).is_none()
}

fn line_value_after_marker(text: &str, indent: usize) -> Option<usize> {
    let marker = sequence_line(text, indent)
        .or_else(|| mapping_colon_at(text, indent))
        .or_else(|| explicit_value_line(text, indent))?;
    Some(skip_ascii_whitespace(text, marker + 1))
}

// The permissive key scan can find a colon in a comment. A value after
// that colon cannot open a multiline scalar, as in "text # example: |".
fn comment_before_value(text: &str, start: usize) -> bool {
    find_trailing_comment(&text[..start], 0).is_some()
}

fn flow_collection_contains_multiline_quote(text: &str) -> bool {
    if text.contains(['*', '&'])
        && let Some(scan) = scan_flow_collection(text)
        && scan.preserve_names
    {
        return scan.multiline_quote;
    }
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_double {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            } else if ch == '\n' || ch == '\r' {
                return true;
            }
            continue;
        }
        if in_single {
            if ch == '\'' {
                if chars.peek().is_some_and(|next| *next == '\'') {
                    chars.next();
                } else {
                    in_single = false;
                }
            } else if ch == '\n' || ch == '\r' {
                return true;
            }
            continue;
        }
        if ch == '\'' {
            in_single = true;
        } else if ch == '"' {
            in_double = true;
        }
    }
    false
}

pub(super) fn compact_nested_document_index(index: usize) -> u32 {
    assert!(
        u32::try_from(index).is_ok(),
        "nested document count exceeded u32::MAX"
    );
    index as u32
}

fn yaml_line_is_block_scalar_body(text: &str, indent: usize, block_scalar_indent: usize) -> bool {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    text.trim_ascii().is_empty() || text.starts_with('\t') || indent > block_scalar_indent
}

fn yaml_line_has_fmt_directive_comment(text: &str) -> bool {
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(text);
    let value_start = text.len() - trimmed.len();
    let Some(comment_start) = find_trailing_comment(text, value_start) else {
        return false;
    };
    text[comment_start..]
        .strip_prefix('#')
        .is_some_and(|rest| rest.trim_ascii_start().starts_with("fmt:"))
}

#[derive(Debug, Clone, Copy)]
pub(super) struct LineValue {
    pub(super) value: Span,
    pub(super) trailing_comment: Option<Span>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct ScalarMetadata {
    pub(super) tag: Option<Span>,
    pub(super) anchor: Option<Span>,
    pub(super) content: Span,
}

pub(super) fn scalar_content_flow_collection_target(
    source: &SourceBuffer,
    content: Span,
) -> Option<DirectiveTargetKind> {
    match source.slice(content).trim_ascii_start().as_bytes().first() {
        Some(b'[') => Some(DirectiveTargetKind::YamlFlowSequence),
        Some(b'{') => Some(DirectiveTargetKind::YamlFlowMapping),
        _ => None,
    }
}

pub(super) fn flow_collection_directive_target(
    source: &SourceBuffer,
    collection: Span,
) -> DirectiveTargetKind {
    scalar_content_flow_collection_target(source, collection)
        .expect("flow collection starts with a flow collection indicator")
}

#[derive(Debug, Clone, Copy)]
pub(super) enum PlainScalarContinuation {
    None,
    Root,
    Nested { parent_indent: usize },
}

#[derive(Debug, Clone, Copy)]
pub(super) struct PlainScalarExtension {
    pub(super) span_end: usize,
    pub(super) value_end: usize,
    pub(super) trailing_comment: Option<Span>,
}

pub(super) fn plain_scalar_continuation_line(
    text: &str,
    continuation: PlainScalarContinuation,
) -> bool {
    if text.trim_ascii_start().starts_with('#') {
        return false;
    }

    // A line-leading U+FEFF is content here. Only spaces can make the
    // next line part of a nested scalar.
    let indent = leading_spaces(text);
    match continuation {
        PlainScalarContinuation::None => false,
        // A continuation may start left of the first word of the value.
        PlainScalarContinuation::Nested { parent_indent } => indent > parent_indent,
        PlainScalarContinuation::Root => {
            // A dash or question mark only introduces a collection at the
            // start of a node. Inside a plain scalar it continues the text.
            indent > 0
                || (!document_marker(text)
                    && !standard_yaml_directive(text)
                    && mapping_colon_at(text, 0).is_none()
                    && explicit_value_line(text, 0).is_none())
        }
    }
}

fn block_comment_can_start(text: &str, value_start: usize, index: usize) -> bool {
    index == value_start || text[..index].ends_with([' ', '\t'])
}

// Inside plain text, quotes and flow delimiters are literal characters.
pub(super) fn plain_scalar_comment_start(text: &str) -> Option<usize> {
    text.match_indices('#')
        .map(|(i, _)| i)
        .find(|&i| block_comment_can_start(text, 0, i))
}

pub(super) fn sequence_item_mapping_colon(value: &str) -> Option<usize> {
    let colon = mapping_colon_from(value, 0)?;
    // Apostrophes in plain text and in its comment can look like a pair
    // of quotes. Only a quoted or flow key can contain a separated hash.
    let key = &value[..colon];
    (plain_scalar_comment_start(key).is_none()
        || key[node_properties_content_start(key, 0)..].starts_with(['\'', '"', '[', '{']))
    .then_some(colon)
}

pub(super) fn split_line_value_comment(
    text: &str,
    value_start: usize,
    line_start: usize,
) -> LineValue {
    let comment_start = find_trailing_comment(text, value_start);
    let value_end = comment_start
        .map(|end| value_start + text[value_start..end].trim_ascii_end().len())
        .unwrap_or(text.len());
    LineValue {
        value: Span::new(line_start + value_start, line_start + value_end),
        trailing_comment: comment_start
            .map(|comment_start| Span::new(line_start + comment_start, line_start + text.len())),
    }
}

pub(super) fn find_trailing_comment(text: &str, value_start: usize) -> Option<usize> {
    find_block_indicator(text, value_start, b'#')
}

pub(super) fn simple_mapping_colon(text: &str) -> Option<usize> {
    find_block_indicator(text, 0, b':')
}

// A whole-line scan must see the same comment as a scan starting at the
// value. Quotes in a leading anchor or alias are part of its name.
fn skip_block_node_properties(text: &str, start: usize) -> usize {
    let mut pos = skip_ascii_whitespace(text, start);
    while compact_sequence_marker_at(text, pos).is_some()
        || explicit_indicator_at(text, pos, b'?').is_some()
    {
        pos = skip_ascii_whitespace(text, pos + 1);
    }
    match text.as_bytes().get(pos) {
        Some(b'*') => anchor_or_alias_token_end(text.as_bytes(), pos),
        Some(b'&' | b'!') => {
            let properties = node_properties(text, pos);
            let start = properties.content.start;
            if properties.anchor.is_some()
                && let Some(colon) = anchored_key_colon(text, start)
            {
                return colon;
            }
            start
        }
        _ => pos,
    }
}

// Key separators and trailing comments use the same quote and flow boundaries.
// The standalone line formatter accepts a colon without a following space.
// Block mappings validate separation after locating the first colon.
fn find_block_indicator(text: &str, start: usize, indicator: u8) -> Option<usize> {
    let bytes = text.as_bytes();
    memchr(indicator, &bytes[start..])?;
    let mut depth = 0usize;
    let mut pos = if indicator == b'#' {
        skip_block_node_properties(text, start)
    } else {
        start
    };
    while let Some(&byte) = bytes.get(pos) {
        match byte {
            b'\'' | b'"' => pos = quoted_scalar_close(text, pos, byte)?,
            b'[' | b'{' => depth += 1,
            b']' | b'}' => depth = depth.saturating_sub(1),
            b':' if indicator == b'#'
                && depth == 0
                && explicit_indicator_at(text, pos, b':').is_some() =>
            {
                pos = skip_block_node_properties(text, pos + 1);
                continue;
            }
            _ if depth == 0
                && byte == indicator
                && (byte != b'#' || block_comment_can_start(text, start, pos)) =>
            {
                return Some(pos);
            }
            _ => {}
        }
        pos += 1;
    }
    None
}

pub(super) fn comment_can_start(text: &str, value_start: usize, index: usize) -> bool {
    index == value_start
        || text[..index]
            .chars()
            .next_back()
            .is_some_and(char::is_whitespace)
}

pub(super) fn flow_colon_is_value_indicator(
    text: &str,
    colon: usize,
    adjacent_allowed: bool,
) -> bool {
    if adjacent_allowed {
        return true;
    }
    let Some(next) = text.as_bytes().get(colon + 1).copied() else {
        return true;
    };
    next.is_ascii_whitespace() || matches!(next, b',' | b']' | b'}')
}

fn trim_end_before(text: &str, start: usize, mut end: usize) -> usize {
    while end > start {
        let Some(ch) = text[..end].chars().next_back() else {
            break;
        };
        if !ch.is_whitespace() {
            break;
        }
        end -= ch.len_utf8();
    }
    end
}

pub(super) fn scalar_metadata(source: &SourceBuffer, value: impl Into<Span>) -> ScalarMetadata {
    let value = value.into();
    let text = source.slice(value);
    if let (Some(first), Some(last)) = (text.as_bytes().first(), text.as_bytes().last())
        && !first.is_ascii_whitespace()
        && !last.is_ascii_whitespace()
        && !matches!(first, b'!' | b'&')
    {
        return ScalarMetadata {
            tag: None,
            anchor: None,
            content: value,
        };
    }
    let (trimmed_start, trimmed_end) = trim_ascii_bounds(text);
    node_properties(
        &source.as_str()[..value.start + trimmed_end],
        value.start + trimmed_start,
    )
}

// Return spans in the caller's coordinates, whether the input is a line
// or a document prefix. A tag and anchor can occur in either order.
fn node_properties(text: &str, start: usize) -> ScalarMetadata {
    let mut cursor = skip_ascii_whitespace(text, start);
    let mut tag = None;
    let mut anchor = None;
    while let Some(&marker @ (b'!' | b'&')) = text.as_bytes().get(cursor) {
        let token_start = cursor;
        while cursor < text.len() && !text.as_bytes()[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        let token = Span::new(token_start, cursor);
        if marker == b'!' {
            tag = Some(token);
        } else {
            anchor = Some(token);
        }
        cursor = skip_ascii_whitespace(text, cursor);
    }
    ScalarMetadata {
        tag,
        anchor,
        content: Span::new(cursor, text.len()),
    }
}

fn node_properties_content_start(text: &str, start: usize) -> usize {
    node_properties(text, start).content.start
}

fn trim_ascii_bounds(text: &str) -> (usize, usize) {
    let bytes = text.as_bytes();
    let mut start = 0usize;
    let mut end = text.len();
    while start < end && bytes[start].is_ascii_whitespace() {
        start += 1;
    }
    while end > start && bytes[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    (start, end)
}

pub(super) fn trim_span_ascii(source: &SourceBuffer, span: Span) -> Span {
    let (start, end) = trim_ascii_bounds(source.slice(span));
    Span::new(span.start + start, span.start + end)
}

pub(super) fn leading_spaces(text: &str) -> usize {
    text.bytes().take_while(|byte| *byte == b' ').count()
}

pub(super) fn indentation(text: &str) -> usize {
    let bom = if text.starts_with('\u{feff}') {
        '\u{feff}'.len_utf8()
    } else {
        0
    };
    bom + leading_spaces(&text[bom..])
}

pub(super) fn tab_in_indentation(text: &str) -> Option<usize> {
    let bom = if text.starts_with('\u{feff}') {
        '\u{feff}'.len_utf8()
    } else {
        0
    };
    for (offset, byte) in text[bom..].bytes().enumerate() {
        match byte {
            b' ' => {}
            b'\t' => return Some(bom + offset),
            _ => return None,
        }
    }
    None
}

pub(super) fn tab_indented_block_at(source: &SourceBuffer, line: usize, end: usize) -> Span {
    let start = source.lines[line].full.start();
    let first_text = source.line_text(line);
    let base_indent = tab_in_indentation(first_text).unwrap_or_else(|| indentation(first_text));
    let mut scan = line + 1;
    while scan < end {
        let text = source.line_text(scan);
        if text.trim_ascii().is_empty()
            || tab_in_indentation(text).is_some()
            || indentation(text) > base_indent
        {
            scan += 1;
            continue;
        }
        break;
    }
    Span::new(start, source.lines[scan - 1].full.end())
}

pub(super) fn mapping_colon_at(text: &str, indent: usize) -> Option<usize> {
    if indentation(text) != indent {
        return None;
    }
    if compact_sequence_marker_at(text, indent).is_some() {
        return None;
    }
    mapping_colon_from(text, indent)
}

pub(super) fn mapping_colon_from(text: &str, key_start_column: usize) -> Option<usize> {
    // Only consume a name at a node boundary. In "all *: value" the
    // asterisk belongs to the plain key.
    let colon = match text.as_bytes().get(key_start_column)? {
        b'*' => {
            let end = anchor_or_alias_token_end(text.as_bytes(), key_start_column);
            skip_ascii_whitespace(text, end)
        }
        b'&' | b'!' => {
            let properties = node_properties(text, key_start_column);
            if properties.anchor.is_some() {
                return anchored_key_colon(text, properties.content.start);
            }
            find_block_indicator(text, key_start_column, b':')?
        }
        _ => find_block_indicator(text, key_start_column, b':')?,
    };
    explicit_indicator_at(text, colon, b':')
}

// After the anchor, only the first content byte can open a quoted
// scalar or collection. An apostrophe in a plain key such as Sam's is
// literal, and neither a colon inside the key nor one in a comment ends it.
fn anchored_key_colon(text: &str, start: usize) -> Option<usize> {
    let value = &text[start..];
    let end = match *value.as_bytes().first()? {
        quote @ (b'\'' | b'"') => quoted_scalar_close(text, start, quote)? + 1,
        b'[' | b'{' => start + scan_flow_collection(value)?.end,
        _ => {
            let end = plain_scalar_comment_start(value).unwrap_or(value.len());
            return value[..end]
                .match_indices(':')
                .find_map(|(pos, _)| explicit_indicator_at(text, start + pos, b':'));
        }
    };
    explicit_indicator_at(text, skip_ascii_whitespace(text, end), b':')
}

pub(super) fn explicit_key_line(text: &str, indent: usize) -> Option<usize> {
    explicit_indicator_line(text, indent, b'?')
}

pub(super) fn explicit_value_line(text: &str, indent: usize) -> Option<usize> {
    explicit_indicator_line(text, indent, b':')
}

fn explicit_indicator_line(text: &str, indent: usize, indicator: u8) -> Option<usize> {
    if indentation(text) != indent {
        return None;
    }
    explicit_indicator_at(text, indent, indicator)
}

pub(super) fn explicit_indicator_at(text: &str, marker: usize, indicator: u8) -> Option<usize> {
    if text.as_bytes().get(marker) != Some(&indicator) {
        return None;
    }
    if text
        .as_bytes()
        .get(marker + 1)
        .is_some_and(|byte| !byte.is_ascii_whitespace())
    {
        return None;
    }
    Some(marker)
}

pub(super) fn sequence_line(text: &str, indent: usize) -> Option<usize> {
    if indentation(text) != indent {
        return None;
    }
    compact_sequence_marker_at(text, indent)
}

pub(super) fn compact_sequence_marker_at(text: &str, marker: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(marker) != Some(&b'-') {
        return None;
    }
    if bytes
        .get(marker + 1)
        .is_some_and(|byte| !byte.is_ascii_whitespace())
    {
        return None;
    }
    Some(marker)
}

pub(super) fn scalar_style(value: &str) -> YamlScalarStyle {
    if value.starts_with('\'') {
        YamlScalarStyle::SingleQuoted
    } else if value.starts_with('"') {
        YamlScalarStyle::DoubleQuoted
    } else {
        YamlScalarStyle::Plain
    }
}

pub(super) fn alias_scalar(value: &str) -> bool {
    let value = value.trim_ascii();
    value.starts_with('*')
        && value.len() > 1
        && anchor_or_alias_token_end(value.as_bytes(), 0) == value.len()
}

pub(super) fn block_scalar_style(header: &str) -> YamlScalarStyle {
    if header.contains('|') {
        YamlScalarStyle::LiteralBlock
    } else {
        YamlScalarStyle::FoldedBlock
    }
}

pub(super) fn document_marker(text: &str) -> bool {
    document_marker_kind(text).is_some()
}

#[derive(Debug, Clone, Copy)]
pub(super) struct DocumentMarkerLine {
    kind: DocumentMarkerKind,
    pub(super) inline_content_start: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DocumentMarkerKind {
    Start,
    End,
}

pub(super) fn document_marker_kind(text: &str) -> Option<DocumentMarkerKind> {
    document_marker_line_info(text).map(|line| line.kind)
}

pub(super) fn document_marker_line_info(text: &str) -> Option<DocumentMarkerLine> {
    let (body, _) = strip_newline(text);
    // A marker only separates documents in column one. With indentation,
    // these characters can begin a plain value inside a collection.
    let (kind, marker) = if body.starts_with("---") {
        (DocumentMarkerKind::Start, "---")
    } else if body.starts_with("...") {
        (DocumentMarkerKind::End, "...")
    } else {
        return None;
    };
    let marker_end = marker.len();
    let rest = &body[marker_end..];
    if rest.is_empty() {
        return Some(DocumentMarkerLine {
            kind,
            inline_content_start: None,
        });
    }
    if !rest
        .chars()
        .next()
        .is_some_and(|ch| ch.is_ascii_whitespace())
    {
        return None;
    }
    let inline_content_start = if kind == DocumentMarkerKind::Start {
        document_marker_inline_content_start(body, marker_end)
    } else {
        None
    };
    Some(DocumentMarkerLine {
        kind,
        inline_content_start,
    })
}

fn document_marker_inline_content_start(body: &str, marker_end: usize) -> Option<usize> {
    let content_start = skip_ascii_whitespace(body, marker_end);
    let content = &body[content_start..];
    if content.is_empty() || content.starts_with('#') || document_marker_property_only(content) {
        None
    } else {
        Some(content_start)
    }
}

fn document_marker_property_only(content: &str) -> bool {
    let comment_start = find_trailing_comment(content, 0).unwrap_or(content.len());
    let content = content[..comment_start].trim_ascii();
    !content.is_empty()
        && content
            .split_whitespace()
            .all(|token| token.starts_with('!') || token.starts_with('&'))
}

pub(super) fn standard_yaml_directive(text: &str) -> bool {
    let trimmed = text.trim_ascii_start();
    trimmed.starts_with("%YAML ") || trimmed.starts_with("%TAG ")
}

pub(super) fn line_ending_for_span(source: &SourceBuffer, span: impl Into<Span>) -> &'static str {
    let span = span.into();
    let text = source.slice(span);
    if text.ends_with("\r\n") {
        "\r\n"
    } else if text.ends_with('\n') {
        "\n"
    } else if text.ends_with('\r') {
        "\r"
    } else {
        ""
    }
}

pub(super) fn preserves_yaml_template_span(
    source: &str,
    delimiters: &[crate::core::directives::TemplateDelimiter],
) -> bool {
    delimiters.iter().any(|delimiter| {
        if delimiter.open.is_empty() || delimiter.close.is_empty() {
            return false;
        }
        let Some(open) = source.find(&delimiter.open) else {
            return false;
        };
        source[open + delimiter.open.len()..].contains(&delimiter.close)
    })
}

#[derive(Debug, Clone, Copy)]
pub(super) struct QuotedScalarBlock {
    pub(super) full: Span,
    pub(super) value: Span,
    pub(super) trailing_comment: Option<Span>,
}

fn supported_quoted_scalar_block_at(
    source: &SourceBuffer,
    line: usize,
    end: usize,
) -> Option<QuotedScalarBlock> {
    let line_info = source.lines.get(line)?;
    let text = source.line_text(line);
    memchr2(b'\'', b'"', text.as_bytes())?;
    let scan = |start| {
        let value = split_line_value_comment(text, start, line_info.text.start());
        let block = quoted_scalar_block_from_value(source, line, end, value)?;
        supported_quoted_scalar_block(source, block)
    };
    let indent = indentation(text);
    let start = line_value_after_marker(text, indent).unwrap_or(indent);
    if let Some(block) = scan(start) {
        return Some(block);
    }

    sequence_line(text, indent)?;
    let colon = mapping_colon_from(text, start)?;
    scan(skip_ascii_whitespace(text, colon + 1))
}

fn supported_quoted_scalar_block(
    source: &SourceBuffer,
    block: QuotedScalarBlock,
) -> Option<QuotedScalarBlock> {
    let metadata = scalar_metadata(source, block.value);
    let raw = source.slice(metadata.content).trim_ascii();
    crate::core::yaml_scalar::decode_quoted_chars(
        raw,
        crate::core::yaml_scalar::DecodePolicy::Format,
        |_| {},
    )?;
    Some(block)
}

pub(super) fn quoted_scalar_block_from_value(
    source: &SourceBuffer,
    line: usize,
    end: usize,
    line_value: LineValue,
) -> Option<QuotedScalarBlock> {
    let metadata = scalar_metadata(source, line_value.value);
    let content = trim_span_ascii(source, metadata.content);
    let first = source.as_str().as_bytes().get(content.start).copied()?;
    if !matches!(first, b'\'' | b'"') {
        return None;
    }

    let close = quoted_scalar_close(source.as_str(), content.start, first)?;
    let close_line = source.line_at_byte(close);
    if close_line == line || close_line >= end {
        return None;
    }

    let close_line_info = source.lines[close_line];
    let close_text = source.line_text(close_line);
    let value_end = close + 1;
    let close_local_end = value_end.checked_sub(close_line_info.text.start())?;
    let trailing_comment = trailing_comment_after_flow_close(
        close_text,
        close_local_end,
        close_line_info.text.start(),
    )?;

    Some(QuotedScalarBlock {
        full: Span::new(source.lines[line].full.start(), close_line_info.full.end()),
        value: Span::new(line_value.value.start, value_end),
        trailing_comment,
    })
}

pub(super) fn quoted_scalar_close(text: &str, start: usize, quote: u8) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut pos = start + 1;

    if quote == b'"' {
        while pos < bytes.len() {
            pos += memchr2(b'"', b'\\', &bytes[pos..])?;
            if bytes[pos] == b'"' {
                return Some(pos);
            }
            // Skip the escaped byte. UTF-8 continuation bytes cannot contain
            // either ASCII delimiter; escape validity is checked by decoding.
            pos += 2;
        }
    } else {
        while pos < bytes.len() {
            pos += memchr(b'\'', &bytes[pos..])?;
            if bytes.get(pos + 1) == Some(&b'\'') {
                pos += 2;
            } else {
                return Some(pos);
            }
        }
    }

    None
}

#[derive(Debug, Clone, Copy)]
pub(super) struct BlockScalar {
    pub(super) full: Span,
    pub(super) header: Span,
    pub(super) header_info: YamlBlockScalarHeader,
    pub(super) value: Span,
    pub(super) body: Span,
    pub(super) trailing_comment: Option<Span>,
}

pub(super) fn block_scalar_at(
    source: &SourceBuffer,
    line: usize,
    end: usize,
) -> Option<BlockScalar> {
    block_scalar_at_impl(source, line, end, None)
}

pub(super) fn block_scalar_at_value(
    source: &SourceBuffer,
    line: usize,
    end: usize,
    value: LineValue,
    base_indent: usize,
) -> Option<BlockScalar> {
    block_scalar_at_impl(source, line, end, Some((value, base_indent)))
}

fn block_scalar_at_impl(
    source: &SourceBuffer,
    line: usize,
    end: usize,
    parsed_value: Option<(LineValue, usize)>,
) -> Option<BlockScalar> {
    let text = source.line_text(line);
    memchr2(b'|', b'>', text.as_bytes())?;
    let line_start = source.lines[line].text.start();
    let document_header = if text.starts_with("---") {
        document_marker_line_info(text)
            .and_then(|marker| marker.inline_content_start)
            .map(|start| (start, node_properties_content_start(text, start)))
    } else {
        None
    };
    let (line_value, base_indent) = if let Some((line_value, indent)) = parsed_value {
        // A permissive key scan can cross a comment or start after a flow
        // opener during layout repair. In those cases a header comment must
        // also be visible at block level. A closed flow key is fine.
        let prefix = &text[..line_value.value.start - line_start];
        if prefix.contains(['#', '[', '{'])
            && find_trailing_comment(text, 0)
                != line_value
                    .trailing_comment
                    .map(|span| span.start - line_start)
        {
            return None;
        }
        (line_value, indent)
    } else if let Some((start, content)) = document_header {
        // Quotes in tags and anchors do not open a quoted scalar.
        let mut value = split_line_value_comment(text, content, line_start);
        value.value.start = line_start + start;
        (value, 0)
    } else {
        let (start, indent) = block_scalar_value_start(text);
        (split_line_value_comment(text, start, line_start), indent)
    };
    let header = source.slice(line_value.value).trim_end();
    let marker = header.rfind(['|', '>'])?;
    if !header[marker + 1..]
        .chars()
        .all(|ch| matches!(ch, '+' | '-' | '0'..='9' | ' '))
    {
        return None;
    }
    let mut header_info = block_scalar_header_info(&header[marker + 1..])?;
    if let Some((_, content)) = document_header {
        if line_start + content != line_value.value.start + marker {
            return None;
        }
    } else if !block_scalar_metadata_prefix(&header[..marker])
        || (header[..marker].contains('&') && node_properties_content_start(header, 0) != marker)
    {
        return None;
    }
    header_info.base_indent = base_indent;
    let mut content_indent = header_info
        .indent
        .map(|indent| base_indent + indent as usize);
    let mut i = line + 1;
    while i < end {
        let candidate = source.line_text(i);
        if candidate.bytes().all(|byte| byte == b' ') {
            i += 1;
            continue;
        }
        let indent = candidate.bytes().take_while(|byte| *byte == b' ').count();
        // At column zero, yaml12 reads even a bare `---` as scalar content.
        // Preserve that ambiguous suffix up to an explicit document end.
        if document_header.is_some() && content_indent.unwrap_or(indent) == 0 {
            if candidate.starts_with("...") && document_marker(candidate) {
                break;
            }
        } else if indent <= base_indent
            // Comments below the content indentation belong to YAML, even when
            // they remain indented farther than the scalar's enclosing parent.
            || candidate.as_bytes().get(indent) == Some(&b'#')
                && content_indent.is_some_and(|content_indent| indent < content_indent)
        {
            break;
        }
        content_indent.get_or_insert(indent);
        i += 1;
    }
    let body = if i == line + 1 {
        Span::empty(source.lines[line].full.end())
    } else {
        Span::new(
            source.lines[line].full.end(),
            source.lines[i - 1].full.end(),
        )
    };
    Some(BlockScalar {
        full: Span::new(source.lines[line].full.start(), body.end),
        header: source.lines[line].full.into(),
        header_info,
        value: Span::new(
            line_value.value.start,
            line_value.value.start + header.len(),
        ),
        body,
        trailing_comment: line_value.trailing_comment,
    })
}

fn block_scalar_header_info(indicators: &str) -> Option<YamlBlockScalarHeader> {
    let mut indent = None;
    let mut chomp = YamlBlockChomp::Clip;
    for ch in indicators.trim_ascii().chars() {
        match ch {
            '+' if chomp == YamlBlockChomp::Clip => chomp = YamlBlockChomp::Keep,
            '-' if chomp == YamlBlockChomp::Clip => chomp = YamlBlockChomp::Strip,
            '1'..='9' if indent.is_none() => indent = ch.to_digit(10).map(|value| value as u8),
            '0' => return None,
            _ => return None,
        }
    }
    Some(YamlBlockScalarHeader {
        indent,
        chomp,
        base_indent: 0,
    })
}

fn block_scalar_value_start(text: &str) -> (usize, usize) {
    let mut value_start = indentation(text);
    let mut base_indent = value_start;
    while let Some(marker) = compact_sequence_marker_at(text, value_start) {
        base_indent = marker;
        value_start = skip_ascii_whitespace(text, marker + 1);
    }
    if let Some(marker) = mapping_colon_from(text, value_start)
        .or_else(|| explicit_indicator_at(text, value_start, b'?'))
        // A colon in a header comment (e.g. "- | # note: text") is not a key.
        && !comment_before_value(text, marker)
    {
        base_indent = value_start;
        value_start = skip_ascii_whitespace(text, marker + 1);
    }
    (value_start, base_indent)
}

fn block_scalar_metadata_prefix(prefix: &str) -> bool {
    let prefix = prefix.trim_ascii();
    prefix.is_empty()
        || prefix
            .split_whitespace()
            .all(|token| token.starts_with('!') || token.starts_with('&'))
}

#[derive(Debug, Clone, Copy)]
pub(super) struct FlowCollectionBlock {
    pub(super) span: Span,
    pub(super) value: Span,
    pub(super) collection: Span,
    pub(super) trailing_comment: Option<Span>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct FlowCollapseHint {
    pub(super) opener: Span,
    pub(super) rest: FlowCollapseRest,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum FlowCollapseRest {
    Empty,
    InlineMapping { key_start: usize, colon: usize },
}

#[derive(Debug, Clone, Copy)]
pub(super) enum FlowCollectionScan {
    Complete(FlowCollectionBlock),
    Incomplete,
}

impl FlowCollectionScan {
    pub(super) fn complete(self) -> Option<FlowCollectionBlock> {
        match self {
            Self::Complete(block) => Some(block),
            Self::Incomplete => None,
        }
    }
}

pub(super) fn flow_collapse_hint_from_value(
    source: &SourceBuffer,
    line: usize,
    end: usize,
    value_start: usize,
    allow_inline_mapping: bool,
) -> Option<FlowCollapseHint> {
    let line_info = source.lines.get(line)?;
    let value = Span::new(line_info.text.start() + value_start, line_info.text.end());
    let metadata = scalar_metadata(source, value);
    if metadata.tag.is_some() || metadata.anchor.is_some() {
        return None;
    }
    let opener_column = metadata.content.start.checked_sub(line_info.text.start())?;
    let opener = flow_collapse_hint_at(source, line, end, opener_column, allow_inline_mapping)?;
    Some(opener)
}

pub(super) fn line_has_flow_collapse_hint_value(
    source: &SourceBuffer,
    line: usize,
    end: usize,
) -> bool {
    if line >= end {
        return false;
    }
    let text = source.line_text(line);
    let Some(value_start) = line_value_after_marker(text, indentation(text)) else {
        return false;
    };
    flow_collapse_hint_from_value(source, line, end, value_start, true).is_some()
}

pub(super) fn flow_collapse_hint_from_standalone_opener(
    source: &SourceBuffer,
    line: usize,
    end: usize,
    min_indent: usize,
) -> Option<FlowCollapseHint> {
    if line >= end {
        return None;
    }
    let text = source.line_text(line);
    let indent = indentation(text);
    if indent < min_indent {
        return None;
    }
    let hint = flow_collapse_hint_at(source, line, end, indent, false)?;
    matches!(hint.rest, FlowCollapseRest::Empty).then_some(hint)
}

fn flow_collapse_hint_at(
    source: &SourceBuffer,
    line: usize,
    end: usize,
    opener_column: usize,
    allow_inline_mapping: bool,
) -> Option<FlowCollapseHint> {
    let line_info = source.lines.get(line)?;
    let text = source.line_text(line);
    let opener_byte = text.as_bytes().get(opener_column).copied()?;
    if !matches!(opener_byte, b'[' | b'{') {
        return None;
    }
    if matches!(
        flow_collection_block_from_value(source, line, end, opener_column, line_info.full.start()),
        Some(FlowCollectionScan::Complete(_))
    ) {
        return None;
    }

    let after_opener = skip_ascii_whitespace(text, opener_column + 1);
    let rest = if after_opener == text.len() {
        flow_collapse_hint_next_line_is_block_collection(source, line + 1, end)?;
        FlowCollapseRest::Empty
    } else if opener_byte == b'{'
        && allow_inline_mapping
        && let Some(colon) = mapping_colon_from(text, after_opener)
    {
        FlowCollapseRest::InlineMapping {
            key_start: after_opener,
            colon,
        }
    } else {
        return None;
    };
    Some(FlowCollapseHint {
        opener: Span::new(
            line_info.text.start() + opener_column,
            line_info.text.start() + opener_column + 1,
        ),
        rest,
    })
}

fn flow_collapse_hint_next_line_is_block_collection(
    source: &SourceBuffer,
    line: usize,
    end: usize,
) -> Option<()> {
    if line >= end {
        return None;
    }
    let text = source.line_text(line);
    if text.trim_ascii().is_empty()
        || text.trim_ascii_start().starts_with('#')
        || tab_in_indentation(text).is_some()
    {
        return None;
    }
    let indent = indentation(text);
    (sequence_line(text, indent).is_some()
        || mapping_colon_at(text, indent).is_some()
        || explicit_key_line(text, indent).is_some())
    .then_some(())
}

fn flow_collection_block_at(
    source: &SourceBuffer,
    line: usize,
    end: usize,
    collection_start: usize,
    span_start: usize,
) -> Option<FlowCollectionScan> {
    let first_line = source.lines.get(line)?;
    let first_text = source.line_text(line);
    if !matches!(
        first_text.as_bytes().get(collection_start),
        Some(b'[' | b'{')
    ) {
        return None;
    }

    let start = first_line.text.start() + collection_start;
    let complete = |last: usize, value_end| {
        let line_info = source.lines[last];
        let trailing_comment = trailing_comment_after_flow_close(
            source.line_text(last),
            value_end - line_info.text.start(),
            line_info.text.start(),
        )?;
        let collection = Span::new(start, value_end);
        Some(FlowCollectionScan::Complete(FlowCollectionBlock {
            span: Span::new(span_start, line_info.full.end()),
            value: collection,
            collection,
            trailing_comment,
        }))
    };

    let mut checked_names = false;
    let mut depth = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    for i in line..end {
        let line_info = source.lines[i];
        let text = source.line_text(i);
        let scan_start = if i == line { collection_start } else { 0 };
        // An apostrophe in a name can pair with a quote in another node.
        // Use the node-aware boundary only for collections with such names.
        // Other inputs retain their existing directive boundaries.
        if !checked_names && text[scan_start..].contains(['&', '*']) {
            checked_names = true;
            let value = &source.as_str()[start..source.lines[end - 1].text.end()];
            if let Some(scan) = scan_flow_collection(value)
                && scan.preserve_names
            {
                let value_end = start + scan.end;
                return complete(source.line_at_byte(value_end - 1), value_end);
            }
        }
        let bytes = text.as_bytes();
        let mut index = scan_start;

        while index < bytes.len() {
            let byte = bytes[index];
            if in_double {
                if escaped {
                    escaped = false;
                    index += 1;
                    continue;
                }
                if byte == b'\\' {
                    escaped = true;
                    index += 1;
                    continue;
                }
                if byte == b'"' {
                    in_double = false;
                }
                index += 1;
                continue;
            }
            if in_single {
                if byte == b'\'' {
                    if bytes.get(index + 1) == Some(&b'\'') {
                        index += 2;
                        continue;
                    } else {
                        in_single = false;
                    }
                }
                index += 1;
                continue;
            }

            match byte {
                b'\'' => in_single = true,
                b'"' => in_double = true,
                b'#' if depth > 0 && comment_can_start(text, scan_start, index) => break,
                b'[' | b'{' => depth += 1,
                b']' | b'}' if depth > 0 => {
                    depth -= 1;
                    if depth == 0 {
                        return complete(i, line_info.text.start() + index + 1);
                    }
                }
                _ => {}
            }
            index += 1;
        }
    }

    Some(FlowCollectionScan::Incomplete)
}

pub(super) fn flow_collection_block_from_value(
    source: &SourceBuffer,
    line: usize,
    end: usize,
    value_start: usize,
    span_start: usize,
) -> Option<FlowCollectionScan> {
    let line_info = source.lines.get(line)?;
    let text = source.line_text(line);
    if value_start >= text.len() {
        return None;
    }
    match text.as_bytes()[value_start] {
        b'[' | b'{' => {
            return flow_collection_block_at(source, line, end, value_start, span_start).map(
                |scan| match scan {
                    FlowCollectionScan::Complete(mut block) => {
                        block.value =
                            Span::new(line_info.text.start() + value_start, block.collection.end);
                        FlowCollectionScan::Complete(block)
                    }
                    FlowCollectionScan::Incomplete => FlowCollectionScan::Incomplete,
                },
            );
        }
        b'!' | b'&' => {}
        byte if byte.is_ascii_whitespace() => {}
        _ => return None,
    }
    let line_value = split_line_value_comment(text, value_start, line_info.text.start());
    let metadata = scalar_metadata(source, line_value.value);
    let collection_start = metadata.content.start.checked_sub(line_info.text.start())?;
    let scan = flow_collection_block_at(source, line, end, collection_start, span_start)?;
    Some(match scan {
        FlowCollectionScan::Complete(mut block) => {
            block.value = Span::new(line_info.text.start() + value_start, block.collection.end);
            FlowCollectionScan::Complete(block)
        }
        FlowCollectionScan::Incomplete => FlowCollectionScan::Incomplete,
    })
}

fn trailing_comment_after_flow_close(
    text: &str,
    value_end: usize,
    line_start: usize,
) -> Option<Option<Span>> {
    let mut cursor = value_end;
    while cursor < text.len() {
        let ch = text[cursor..].chars().next()?;
        if ch == '#' && comment_can_start(text, value_end, cursor) {
            return Some(Some(Span::new(
                line_start + cursor,
                line_start + text.len(),
            )));
        }
        if !ch.is_whitespace() {
            return None;
        }
        cursor += ch.len_utf8();
    }
    Some(None)
}

pub(super) fn line_flow_value_start(text: &str) -> Option<usize> {
    let indent = indentation(text);
    let value_start = if let Some(marker) = sequence_line(text, indent) {
        skip_ascii_whitespace(text, marker + 1)
    } else if let Some(colon) = mapping_colon_at(text, indent) {
        skip_ascii_whitespace(text, colon + 1)
    } else {
        indent
    };
    let collection_start = node_properties_content_start(text, value_start);
    matches!(text.as_bytes().get(collection_start), Some(b'[' | b'{')).then_some(value_start)
}

pub(super) fn skip_ascii_whitespace(text: &str, mut cursor: usize) -> usize {
    while cursor < text.len() && text.as_bytes()[cursor].is_ascii_whitespace() {
        cursor += 1;
    }
    cursor
}

pub(super) fn unsupported_flow_block_at(
    source: &SourceBuffer,
    line: usize,
    end: usize,
) -> Option<Span> {
    let start = source.lines[line].full.start();
    let mut depth = 0usize;
    let mut saw_flow = false;
    let mut unsupported = false;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut i = line;

    while i < end {
        let text = source.line_text(i);
        for ch in text.chars() {
            if in_double {
                if escaped {
                    escaped = false;
                    continue;
                }
                if ch == '\\' {
                    escaped = true;
                    continue;
                }
                if ch == '"' {
                    in_double = false;
                }
                continue;
            }
            if in_single {
                if ch == '\'' {
                    in_single = false;
                }
                continue;
            }

            match ch {
                '\'' => in_single = true,
                '"' => in_double = true,
                '#' if depth > 0 => {
                    unsupported = true;
                    break;
                }
                '[' | '{' => {
                    saw_flow = true;
                    depth += 1;
                    if i > line {
                        unsupported = true;
                    }
                }
                ']' | '}' if depth > 0 => {
                    depth -= 1;
                    if i > line {
                        unsupported = true;
                    }
                    if depth == 0 && saw_flow && (i > line || unsupported) {
                        return Some(Span::new(start, source.lines[i].full.end()));
                    }
                }
                _ => {}
            }
        }

        if saw_flow && depth == 0 {
            return (i > line || unsupported).then(|| Span::new(start, source.lines[i].full.end()));
        }
        if !saw_flow {
            return None;
        }
        if saw_flow && i > line {
            unsupported = true;
        }
        i += 1;
    }

    (saw_flow && (depth > 0 || unsupported))
        .then(|| Span::new(start, source.lines[end.saturating_sub(1)].full.end()))
}

pub(super) fn yaml_error_at(
    source: &SourceBuffer,
    byte: usize,
    message: impl Into<String>,
) -> YamarkError {
    let (line, column) = source.line_column_at_byte(byte);
    YamarkError::at(message, line, column)
}
