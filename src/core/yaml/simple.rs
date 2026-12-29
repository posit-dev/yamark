//! Standalone line and flow-table formatting helpers.

use super::policy::name_has_punctuation;
use super::syntax::{
    find_trailing_comment, indentation, mapping_colon_from, skip_ascii_whitespace,
};

use crate::core::yaml_scan::tokens::{TokenKind, Tokens};
use crate::core::yaml_scan::{
    YamlIndicatorKind as Indicator, YamlPropertyTokenKind as Property,
    YamlScalarTokenKind as Scalar,
};

pub fn format_simple_yaml_line(line: &str) -> String {
    let (body, newline) = strip_newline(line);
    let indent_len = indentation(body);
    let indent = &body[..indent_len];
    let trimmed = body[indent_len..].trim_ascii_end();

    if trimmed.starts_with(['*', '&']) {
        return line.to_owned();
    }

    if let Some(rest) = trimmed.strip_prefix("-") {
        if rest.is_empty() {
            return format!("{indent}-{newline}");
        }
        if rest.chars().next().is_some_and(char::is_whitespace) {
            return format!(
                "{indent}- {}{newline}",
                normalize_flow_value(rest.trim_ascii_start())
            );
        }
    }

    if let Some(colon) = simple_mapping_colon(trimmed) {
        let key = key_before_colon(&trimmed[..colon]);
        let value = normalize_flow_value(trimmed[colon + 1..].trim_ascii_start());
        if value.is_empty() {
            format!("{indent}{key}:{newline}")
        } else {
            format!("{indent}{key}: {value}{newline}")
        }
    } else {
        format!("{indent}{trimmed}{newline}")
    }
}

pub fn format_flow_table(source: &str) -> String {
    let mut rows = Vec::new();
    for line in source.split_inclusive('\n') {
        let (body, newline) = strip_newline(line);
        let indent_len = body.bytes().take_while(|byte| *byte == b' ').count();
        let indent = &body[..indent_len];
        let trimmed = body[indent_len..].trim_ascii();
        let Some(fields) = parse_flow_mapping_row(trimmed) else {
            return source.to_owned();
        };
        rows.push((indent, fields, newline));
    }
    let first_width = rows
        .iter()
        .map(|(_, fields, _)| {
            let (key, value) = fields[0];
            key.chars().count() + 2 + value.chars().count()
        })
        .max()
        .unwrap_or(0);
    let mut out = String::new();
    for (indent, fields, newline) in rows {
        out.push_str(indent);
        out.push_str("- {");
        for (index, (key, value)) in fields.iter().enumerate() {
            out.push_str(key);
            out.push_str(": ");
            out.push_str(value);
            if index + 1 < fields.len() {
                out.push(',');
                if index == 0 {
                    let rendered = key.chars().count() + 2 + value.chars().count();
                    out.push_str(&" ".repeat(first_width.saturating_sub(rendered) + 1));
                } else {
                    out.push(' ');
                }
            }
        }
        out.push('}');
        out.push_str(newline);
    }
    out
}

pub(super) fn strip_newline(line: &str) -> (&str, &str) {
    if let Some(line) = line.strip_suffix("\r\n") {
        (line, "\r\n")
    } else if let Some(line) = line.strip_suffix('\n') {
        (line, "\n")
    } else if let Some(line) = line.strip_suffix('\r') {
        (line, "\r")
    } else {
        (line, "")
    }
}

// Only the standalone helper accepts a missing space after a simple key.
// A colon inside a tag, quoted key or comment never separates the value.
fn simple_mapping_colon(text: &str) -> Option<usize> {
    let key = Tokens::new(text, 0).find(|token| {
        !matches!(
            token.kind,
            TokenKind::Property(Property::Tag | Property::Anchor)
        )
    })?;
    let TokenKind::Scalar(kind) = key.kind else {
        return mapping_colon_from(text, 0);
    };
    let end = skip_ascii_whitespace(text, key.span.end);
    let separator = (text.as_bytes().get(end) == Some(&b':')).then_some(end);
    if kind == Scalar::Plain
        && let Some(offset) = text[key.span.start..key.span.end].find(':')
    {
        // Prefer the separated colon in "api:v1: value". In "key:{a: 1}"
        // the first separated colon already belongs to the nested value.
        let colon = key.span.start + offset;
        if separator.is_none() || text[colon + 1..].starts_with(['[', '{', '\'', '"']) {
            return Some(colon);
        }
    }
    separator
}

// Keep separation when the last token is a name. In "&empty : value"
// removing the gap would make the colon part of the anchor.
fn key_before_colon(text: &str) -> &str {
    let key = text.trim_ascii_start();
    let trimmed = key.trim_ascii_end();
    if key.len() != trimmed.len()
        && Tokens::new(trimmed, 0)
            .last()
            .is_some_and(|token| matches!(token.kind, TokenKind::Property(_)))
    {
        return key;
    }
    trimmed
}

// Standalone helpers only normalize the outer collection. Borrow each
// field verbatim, including any nested collections and quoted punctuation.
fn flow_fields(text: &str) -> Option<Vec<(Option<&str>, &str)>> {
    let close = match text.as_bytes().first()? {
        b'[' => Indicator::FlowSequenceEnd,
        b'{' => Indicator::FlowMappingEnd,
        _ => return None,
    };
    let mut fields = Vec::new();
    let mut start = 1;
    let mut key = None;
    for token in Tokens::new(text, 0) {
        match token.kind {
            TokenKind::Property(Property::Alias | Property::Anchor)
                if name_has_punctuation(&text[token.span.start..token.span.end]) =>
            {
                return None;
            }
            TokenKind::Comment => return None,
            TokenKind::Indicator(Indicator::MappingValue) if token.depth == 1 => {
                let name = key_before_colon(&text[start..token.span.start]);
                if name.is_empty() || name.starts_with('*') || key.is_some() {
                    return None;
                }
                key = Some(name);
                start = token.span.end;
            }
            TokenKind::Indicator(indicator)
                if (token.depth == 1 && indicator == Indicator::FlowEntrySeparator)
                    || (token.depth == 0 && indicator == close) =>
            {
                let value = text[start..token.span.start].trim_ascii();
                if value.is_empty() {
                    return None;
                }
                fields.push((key.take(), value));
                start = token.span.end;
                if indicator == close {
                    return (start == text.len()).then_some(fields);
                }
            }
            _ => {}
        }
    }
    None
}

fn parse_flow_mapping_row(trimmed: &str) -> Option<Vec<(&str, &str)>> {
    let row = trimmed.strip_prefix("- ")?;
    row.strip_prefix('{')?;
    flow_fields(row)?
        .into_iter()
        .map(|(key, value)| Some((key?, value)))
        .collect()
}

pub(super) fn format_markdown_yaml_block_value(value: &str) -> String {
    replace_folded_block_marker(value.trim_ascii())
}

fn replace_folded_block_marker(source: &str) -> String {
    let (body, newline) = strip_newline(source);
    let comment_start = find_trailing_comment(body, 0).unwrap_or(body.len());
    let Some(marker) = body[..comment_start].rfind('>') else {
        return source.to_owned();
    };
    let mut out = String::with_capacity(source.len());
    out.push_str(&body[..marker]);
    out.push('|');
    out.push_str(&body[marker + 1..]);
    out.push_str(newline);
    out
}

fn normalize_flow_value(value: &str) -> String {
    let text = value.trim_ascii();
    let Some(fields) = flow_fields(text) else {
        return text.to_owned();
    };
    let mut out = String::with_capacity(text.len());
    out.push_str(&text[..1]);
    for (index, (key, value)) in fields.into_iter().enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        if let Some(key) = key {
            out.push_str(key);
            out.push_str(": ");
        }
        out.push_str(value);
    }
    out.push_str(&text[text.len() - 1..]);
    out
}
