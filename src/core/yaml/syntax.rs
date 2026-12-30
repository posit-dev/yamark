//! Source-level YAML indicators, scalar boundaries, properties, and preservation checks.

use super::simple::strip_newline;
use crate::core::directives::DirectiveTargetKind;
use crate::core::source::{SourceBuffer, Span};
use crate::core::yaml_model::{YamlBlockChomp, YamlBlockScalarHeader, YamlScalarStyle};
use crate::core::yaml_scan::tokens::{TokenKind, Tokens, property_end, quoted_scalar_close};
use crate::core::yaml_scan::{
    DocumentMarkerKind, YamlIndicatorKind as Indicator, YamlLineScan, document_marker_prefix,
    line_token_start,
};
pub(super) use crate::core::yaml_scan::{indentation, leading_spaces, tab_in_indentation};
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
    lines: &std::ops::Range<usize>,
) -> bool {
    let mut line = lines.start;
    while line < lines.end {
        let text = source.line_text(line);
        if let Some(marker) = document_marker_line_info(text)
            && document_marker_inline_content_requires_preservation(text, marker)
        {
            return true;
        }
        if let Some(block) = block_scalar_at(source, line, lines.end) {
            line = source.line_at_byte(block.full.end.saturating_sub(1)) + 1;
            continue;
        }
        // Inspect a complete collection once. Continuation lines belong to
        // its flow context, even when they start with a block indicator.
        if let Some(start) = line_flow_value_start(text)
            && let Some(FlowCollectionScan::Complete(block)) = flow_collection_block_from_value(
                source,
                line,
                lines.end,
                start,
                source.lines[line].full.start(),
            )
        {
            let last = source.line_at_byte(block.collection.end - 1);
            // Parsed keys and collection properties can retain this entry
            // locally. An interior directive can affect the following rows.
            if last > line && flow_contains_directive(source.slice(block.collection)) {
                return true;
            }
            line = last + 1;
            continue;
        }
        let quoted_block = supported_quoted_scalar_block_at(source, line, lines.end);
        if unsupported_yaml_line_syntax(source, line, lines.end, quoted_block.is_some()) {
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

pub(super) fn yaml_scan_has_tab_indentation(
    source: &SourceBuffer,
    lines: &std::ops::Range<usize>,
) -> bool {
    if !lines
        .clone()
        .any(|line| tab_in_indentation(source.line_text(line)).is_some())
    {
        return false;
    }
    let mut line = lines.start;
    while line < lines.end {
        if tab_in_indentation(source.line_text(line)).is_some() {
            return true;
        }
        if let Some(block) = block_scalar_at(source, line, lines.end) {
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
    if trimmed.starts_with('%') {
        return true;
    }
    if !supported_multiline_quote && line_starts_unclosed_quoted_scalar(text) {
        return true;
    }

    let indent = indentation(text);
    // The block parser accepts plain text starting in ':' or '?' when
    // there is no separation after the punctuation.
    if explicit_key_line(text, indent).is_some() {
        return explicit_key_has_unsupported_multiline_key(source, line, end, indent);
    }
    // A tagged or anchored key can have its value beside it or below it.
    // Keep the existing boundary for a quoted continuation on such a key.
    if trimmed.starts_with(['&', '!'])
        && (property_only_line_requires_preservation(trimmed)
            || supported_multiline_quote && mapping_colon_at(text, indent).is_some())
    {
        return true;
    }
    if trimmed.starts_with('*') {
        // An alias is a complete node. The colon in "*alias: text" belongs
        // to the name, so the remaining text is not a mapping value.
        let end = property_end(trimmed.as_bytes(), 0);
        let rest = trimmed[end..].trim_ascii_start();
        return !rest.is_empty() && !rest.starts_with('#');
    }
    if mapping_value_has_unsupported_property_token(text, indent) {
        return true;
    }
    let sequence_value = sequence_entry_value_start(text, indent);
    if let Some(colon) = explicit_indicator_at(text, indent, b':') {
        // In `: ? |-` and `: - ? |-` the leading colon hides the block
        // header from the line scanner. Moving the child below the colon
        // would turn a key parsed as plain text into a block scalar.
        let key = sequence_value.unwrap_or_else(|| skip_ascii_whitespace(text, colon + 1));
        if explicit_indicator_at(text, key, b'?').is_some()
            && text[node_properties_content_start(text, key + 1)..].starts_with(['|', '>'])
        {
            return true;
        }
    }
    let Some(start) = sequence_value else {
        return false;
    };
    let item = &text[start..];
    if explicit_indicator_at(item, 0, b'?').is_some() {
        // In both `: - ? key` and `- ? key`, the value indicator aligns
        // with `?`. Keep the file intact for a compact mapping used as
        // the key, as in `- ? earth: blue`.
        let key = item[1..].trim_ascii_start();
        return !key.starts_with(['[', '{'])
            && (mapping_colon_from(key, 0).is_some()
                || explicit_key_has_unsupported_multiline_key(source, line, end, start));
    }
    // Retain the existing boundary for a quoted continuation after a
    // question-prefixed key on a dash, as for tagged keys above.
    if supported_multiline_quote && item.starts_with('?') {
        return true;
    }
    if !item.starts_with(['&', '!']) {
        return false;
    }
    let end = find_trailing_comment(item, 0).unwrap_or(item.len());
    item[..end].contains(" : ")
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
    starts_with_colon_name(&text[value_start..])
}

pub(super) fn starts_with_colon_name(value: &str) -> bool {
    let bytes = value.as_bytes();
    matches!(bytes.first(), Some(b'&' | b'*')) && value[..property_end(bytes, 0)].contains(':')
}

fn sequence_entry_value_start(text: &str, indent: usize) -> Option<usize> {
    // The first dash may share the explicit value indicator's line.
    let start = explicit_value_line(text, indent)
        .map_or(indent, |colon| skip_ascii_whitespace(text, colon + 1));
    let marker = compact_sequence_marker_at(text, start)?;
    let mut value_start = skip_ascii_whitespace(text, marker + 1);
    while let Some(marker) = compact_sequence_marker_at(text, value_start) {
        value_start = skip_ascii_whitespace(text, marker + 1);
    }
    (value_start < text.len()).then_some(value_start)
}

fn flow_collection_end(value: &str) -> Option<usize> {
    Tokens::new(value, 0)
        .find(|token| {
            token.depth == 0
                && matches!(
                    token.kind,
                    TokenKind::Indicator(Indicator::FlowSequenceEnd | Indicator::FlowMappingEnd)
                )
        })
        .map(|token| token.span.end)
}

fn line_starts_unclosed_quoted_scalar(text: &str) -> bool {
    let indent = indentation(text);
    let start = line_value_after_marker(text, indent).unwrap_or(indent);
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
    let Some(comment_start) = find_trailing_comment(text, line_token_start(text)) else {
        return false;
    };
    is_fmt_comment(&text[comment_start..])
}

fn flow_contains_directive(text: &str) -> bool {
    text.contains("fmt:")
        && Tokens::new(text, 0).any(|token| {
            token.kind == TokenKind::Comment
                && is_fmt_comment(&text[token.span.start..token.span.end])
        })
}

fn is_fmt_comment(text: &str) -> bool {
    text.strip_prefix('#')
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

pub(super) fn find_trailing_comment(text: &str, start: usize) -> Option<usize> {
    memchr(b'#', &text.as_bytes()[start..])?;
    Tokens::new(text, start)
        .find(|token| {
            token.depth == 0
                && token.kind == TokenKind::Comment
                && block_comment_can_start(text, start, token.span.start)
        })
        .map(|token| token.span.start)
}

// Keep the established preservation policy for text like "It's sunny # note".
// This controls rewriting a scalar, never where its key or comment ends.
pub(super) fn plain_comment_is_ambiguous(value: &str) -> bool {
    let mut depth = 0usize;
    let mut pos = 0;
    while let Some(&byte) = value.as_bytes().get(pos) {
        match byte {
            b'\'' | b'"' => {
                let Some(end) = quoted_scalar_close(value, pos, byte) else {
                    return true;
                };
                pos = end;
            }
            b'[' | b'{' => depth += 1,
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
        pos += 1;
    }
    depth != 0
}

pub(super) fn comment_can_start(text: &str, value_start: usize, index: usize) -> bool {
    index == value_start
        || text[..index]
            .chars()
            .next_back()
            .is_some_and(char::is_whitespace)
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
        cursor = property_end(text.as_bytes(), token_start);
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

// Only spaces establish the block margin. A tab can separate a comment
// from that margin, or become content if the block moves left.
pub(super) fn comment_indent(text: &str) -> Option<usize> {
    text.trim_start_matches([' ', '\t'])
        .starts_with('#')
        .then(|| indentation(text))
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

pub(super) fn mapping_colon_from(text: &str, start: usize) -> Option<usize> {
    memchr(b':', &text.as_bytes()[start..])?;
    Tokens::new(text, start)
        .find(|token| {
            token.depth == 0 && token.kind == TokenKind::Indicator(Indicator::MappingValue)
        })
        .map(|token| token.span.start)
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
    value.starts_with('*') && value.len() > 1 && property_end(value.as_bytes(), 0) == value.len()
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

pub(super) fn document_marker_kind(text: &str) -> Option<DocumentMarkerKind> {
    document_marker_line_info(text).map(|line| line.kind)
}

pub(super) fn document_marker_line_info(text: &str) -> Option<DocumentMarkerLine> {
    let (body, _) = strip_newline(text);
    let (kind, marker_end) = document_marker_prefix(body)?;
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
    // A verbatim tag ends in '>' and an anchor can contain either marker.
    // Only the first byte after the properties can introduce the scalar.
    let marker = node_properties_content_start(header, 0);
    if !header[marker..].starts_with(['|', '>'])
        || document_header
            .is_some_and(|(_, content)| line_start + content != line_value.value.start + marker)
    {
        return None;
    }
    let mut header_info = block_scalar_header_info(&header[marker + 1..])?;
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
            || comment_indent(candidate).is_some()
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
    for ch in indicators.trim_matches(' ').chars() {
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
    {
        base_indent = value_start;
        value_start = skip_ascii_whitespace(text, marker + 1);
    }
    (value_start, base_indent)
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
    if indent < min_indent || !matches!(text[indent..].trim_ascii_end(), "[" | "{") {
        return None;
    }
    match flow_entry_at(source, line, end, indent)? {
        FlowEntry::Collapse(hint) => Some(hint),
        FlowEntry::Collection(_) | FlowEntry::BracedKey | FlowEntry::Unclosed => None,
    }
}

pub(super) enum FlowEntry {
    Collection(FlowCollectionBlock),
    BracedKey,
    Collapse(FlowCollapseHint),
    Unclosed,
}

// Both attached and detached openers can request block-to-flow layout.
// A failed flow scan alone cannot distinguish a block key from a literal
// bracket in a block value. Look for the outer key separator before repair.
pub(super) fn flow_entry_at(
    source: &SourceBuffer,
    line: usize,
    end: usize,
    opener_column: usize,
) -> Option<FlowEntry> {
    let line_info = source.lines[line];
    let text = source.line_text(line);
    let scan =
        flow_collection_block_from_value(source, line, end, opener_column, line_info.full.start());
    let unclosed = match scan {
        Some(FlowCollectionScan::Complete(block)) => return Some(FlowEntry::Collection(block)),
        Some(FlowCollectionScan::Incomplete) => Some(FlowEntry::Unclosed),
        None => None,
    };
    let Some(opener @ (b'[' | b'{')) = text.as_bytes().get(opener_column).copied() else {
        return unclosed;
    };
    // An implicit key must close on the same line.
    let value = &text[opener_column..];
    if opener == b'{'
        && scan.is_none()
        && let Some(close) = flow_collection_end(value)
        && value[..close].ends_with('}')
        && explicit_indicator_at(value, skip_ascii_whitespace(value, close), b':').is_some()
    {
        return Some(FlowEntry::BracedKey);
    }
    let after_opener = skip_ascii_whitespace(text, opener_column + 1);
    let rest = if after_opener == text.len() && next_line_is_block_collection(source, line + 1, end)
    {
        FlowCollapseRest::Empty
    } else if opener == b'{'
        && let Some(colon) = mapping_colon_from(text, after_opener)
    {
        FlowCollapseRest::InlineMapping {
            key_start: after_opener,
            colon,
        }
    } else {
        return unclosed;
    };
    Some(FlowEntry::Collapse(FlowCollapseHint {
        opener: Span::new(
            line_info.text.start() + opener_column,
            line_info.text.start() + opener_column + 1,
        ),
        rest,
    }))
}

fn next_line_is_block_collection(source: &SourceBuffer, line: usize, end: usize) -> bool {
    if line >= end {
        return false;
    }
    let text = source.line_text(line);
    if text.trim_ascii().is_empty()
        || text.trim_ascii_start().starts_with('#')
        || tab_in_indentation(text).is_some()
    {
        return false;
    }
    let indent = indentation(text);
    sequence_line(text, indent).is_some()
        || mapping_colon_at(text, indent).is_some()
        || explicit_key_line(text, indent).is_some()
}

pub(super) fn flow_collection_block_from_value(
    source: &SourceBuffer,
    line: usize,
    end: usize,
    value_start: usize,
    span_start: usize,
) -> Option<FlowCollectionScan> {
    let first_line = source.lines.get(line)?;
    let text = source.line_text(line);
    let collection_start = node_properties_content_start(text, value_start);
    if !matches!(text.as_bytes().get(collection_start), Some(b'[' | b'{')) {
        return None;
    }

    // A separated dash starts a block entry and cannot start a flow
    // scalar. Stop before brackets in that entry or its siblings.
    if line + 1 < end && text[collection_start + 1..].trim_ascii().is_empty() {
        let next = source.line_text(line + 1);
        if compact_sequence_marker_at(next, indentation(next)).is_some() {
            return Some(FlowCollectionScan::Incomplete);
        }
    }
    let start = first_line.text.start() + collection_start;
    let value = &source.as_str()[start..source.lines[end - 1].text.end()];
    let Some(end) = flow_collection_end(value) else {
        return Some(FlowCollectionScan::Incomplete);
    };
    let value_end = start + end;
    let last = source.line_at_byte(value_end - 1);
    let line_info = source.lines[last];
    let trailing_comment = trailing_comment_after_flow_close(
        source.line_text(last),
        value_end - line_info.text.start(),
        line_info.text.start(),
    )?;
    let collection = Span::new(start, value_end);
    Some(FlowCollectionScan::Complete(FlowCollectionBlock {
        span: Span::new(span_start, line_info.full.end()),
        value: Span::new(first_line.text.start() + value_start, value_end),
        collection,
        trailing_comment,
    }))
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

fn line_flow_value_start(text: &str) -> Option<usize> {
    memchr2(b'[', b'{', text.as_bytes())?;
    let indent = indentation(text);
    let start = document_marker_line_info(text)
        .and_then(|marker| marker.inline_content_start)
        .or_else(|| sequence_entry_value_start(text, indent))
        .unwrap_or(indent);
    let start = mapping_colon_from(text, start)
        .map_or(start, |colon| skip_ascii_whitespace(text, colon + 1));
    let content = node_properties_content_start(text, start);
    matches!(text.as_bytes().get(content), Some(b'[' | b'{')).then_some(start)
}

pub(super) fn skip_ascii_whitespace(text: &str, mut cursor: usize) -> usize {
    while cursor < text.len() && text.as_bytes()[cursor].is_ascii_whitespace() {
        cursor += 1;
    }
    cursor
}

pub(super) fn yaml_error_at(
    source: &SourceBuffer,
    byte: usize,
    message: impl Into<String>,
) -> YamarkError {
    let (line, column) = source.line_column_at_byte(byte);
    YamarkError::at(message, line, column)
}
