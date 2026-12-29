//! Scan from a known YAML node boundary. A scalar or name consumes its
//! complete spelling, so punctuation inside it cannot start another token.
//! Positions are byte offsets in the borrowed input. No token list is built.

use super::{
    YamlIndicatorKind as Indicator, YamlPropertyTokenKind as Property,
    YamlScalarTokenKind as Scalar,
};
use crate::core::directives::TemplateDelimiter;
use crate::core::source::Span;
use memchr::{memchr, memchr2};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::core) enum TokenKind {
    Indicator(Indicator),
    Property(Property),
    Scalar(Scalar),
    Comment,
}

pub(in crate::core) struct Token {
    pub(in crate::core) kind: TokenKind,
    pub(in crate::core) span: Span,
    // Both delimiters of a collection have the depth of its parent.
    pub(in crate::core) depth: usize,
}

pub(in crate::core) struct Tokens<'a> {
    text: &'a str,
    delimiters: &'a [TemplateDelimiter],
    pos: usize,
    depth: usize,
    adjacent_value: bool,
}

impl<'a> Tokens<'a> {
    pub(in crate::core) fn new(text: &'a str, pos: usize) -> Self {
        Self {
            text,
            delimiters: &[],
            pos,
            depth: 0,
            adjacent_value: false,
        }
    }

    pub(in crate::core) fn with_templates(mut self, delimiters: &'a [TemplateDelimiter]) -> Self {
        self.delimiters = delimiters;
        self
    }
}

impl Iterator for Tokens<'_> {
    type Item = Token;

    fn next(&mut self) -> Option<Token> {
        let text = self.text;
        let bytes = text.as_bytes();
        while bytes.get(self.pos).is_some_and(u8::is_ascii_whitespace) {
            self.pos += 1;
        }
        let start = self.pos;
        let byte = *bytes.get(start)?;
        let flow = self.depth > 0;
        let mut depth = self.depth;
        let adjacent = std::mem::take(&mut self.adjacent_value);
        self.pos += 1;
        let kind = match byte {
            b'#' => {
                self.pos =
                    memchr2(b'\r', b'\n', &bytes[start..]).map_or(bytes.len(), |i| start + i);
                TokenKind::Comment
            }
            b'!' => {
                self.pos = property_end(bytes, start);
                // In a flow pair the tag can be the entire key, as in { !!str: value }.
                if flow && bytes[self.pos - 1] == b':' && separated(bytes, self.pos - 1, flow) {
                    self.pos -= 1;
                }
                TokenKind::Property(Property::Tag)
            }
            b'&' | b'*' => {
                self.pos = property_end(bytes, start);
                TokenKind::Property(if byte == b'&' {
                    Property::Anchor
                } else {
                    Property::Alias
                })
            }
            b'[' | b'{' => {
                self.depth += 1;
                TokenKind::Indicator(if byte == b'[' {
                    Indicator::FlowSequenceStart
                } else {
                    Indicator::FlowMappingStart
                })
            }
            b']' | b'}' if flow => {
                self.depth -= 1;
                depth = self.depth;
                self.adjacent_value = true;
                TokenKind::Indicator(if byte == b']' {
                    Indicator::FlowSequenceEnd
                } else {
                    Indicator::FlowMappingEnd
                })
            }
            b',' if flow => TokenKind::Indicator(Indicator::FlowEntrySeparator),
            b'-' if !flow && separated(bytes, start, flow) => {
                TokenKind::Indicator(Indicator::SequenceEntry)
            }
            b'?' if separated(bytes, start, flow) => TokenKind::Indicator(Indicator::ExplicitKey),
            b':' if flow && adjacent || separated(bytes, start, flow) => {
                TokenKind::Indicator(Indicator::MappingValue)
            }
            b'|' | b'>' if !flow => {
                while matches!(bytes.get(self.pos), Some(b'+' | b'-' | b'0'..=b'9')) {
                    self.pos += 1;
                }
                TokenKind::Indicator(Indicator::BlockScalarHeader)
            }
            b'\'' | b'"' => {
                self.pos = quoted_scalar_close(text, start, byte).map_or(text.len(), |end| end + 1);
                self.adjacent_value = true;
                TokenKind::Scalar(if byte == b'\'' {
                    Scalar::SingleQuoted
                } else {
                    Scalar::DoubleQuoted
                })
            }
            _ => {
                self.pos = plain_end(text, start, flow, self.delimiters);
                TokenKind::Scalar(Scalar::Plain)
            }
        };
        Some(Token {
            kind,
            span: Span::new(start, self.pos),
            depth,
        })
    }
}

// Called at the start of a tag, anchor or alias. Separation and flow
// delimiters end a name. A verbatim tag can contain the delimiters too.
// Quotes, hashes and colons inside names are part of their spelling.
pub(in crate::core) fn property_end(bytes: &[u8], start: usize) -> usize {
    if bytes[start..].starts_with(b"!<") {
        let uri = start + 2;
        return memchr(b'>', &bytes[uri..]).map_or(bytes.len(), |i| uri + i + 1);
    }
    let mut end = start + 1;
    while let Some(&byte) = bytes.get(end) {
        if byte.is_ascii_whitespace() || matches!(byte, b',' | b'[' | b']' | b'{' | b'}') {
            break;
        }
        end += 1;
    }
    end
}

fn separated(bytes: &[u8], pos: usize, flow: bool) -> bool {
    bytes
        .get(pos + 1)
        .is_none_or(|next| next.is_ascii_whitespace() || flow && matches!(next, b',' | b']' | b'}'))
}

fn plain_end(text: &str, start: usize, flow: bool, delimiters: &[TemplateDelimiter]) -> usize {
    let bytes = text.as_bytes();
    let mut pos = start;
    while let Some(&byte) = bytes.get(pos) {
        if !delimiters.is_empty()
            && let Some(end) = template_end(text, pos, delimiters)
        {
            pos = end;
            continue;
        }
        if flow && matches!(byte, b',' | b'[' | b'{' | b']' | b'}')
            || byte == b':' && separated(bytes, pos, flow)
            || byte == b'#' && pos > start && matches!(bytes[pos - 1], b' ' | b'\t' | b'\r' | b'\n')
        {
            break;
        }
        pos += 1;
    }
    while bytes[pos - 1].is_ascii_whitespace() {
        pos -= 1;
    }
    pos
}

fn template_end(text: &str, pos: usize, delimiters: &[TemplateDelimiter]) -> Option<usize> {
    delimiters.iter().find_map(|delimiter| {
        if delimiter.open.is_empty()
            || delimiter.close.is_empty()
            || !text.as_bytes()[pos..].starts_with(delimiter.open.as_bytes())
        {
            return None;
        }
        let start = pos + delimiter.open.len();
        Some(start + text[start..].find(&delimiter.close)? + delimiter.close.len())
    })
}

pub(in crate::core) fn quoted_scalar_close(text: &str, start: usize, quote: u8) -> Option<usize> {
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
