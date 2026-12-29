//! Public, line-oriented YAML scan and the lexical rules shared with the parser.

pub(super) mod tokens;

use crate::core::source::{LineEnding, SourceBuffer, Span};
use tokens::{TokenKind, Tokens};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct YamlLineScan {
    pub range: Span,
    pub start_line: usize,
    pub end_line: usize,
    pub source_scans: usize,
    pub scanned_lines: usize,
    pub tab_indentation: Option<YamlTabIndentation>,
    pub lines: Vec<YamlScannedLine>,
}

impl YamlLineScan {
    pub fn has_tab_indentation(&self, source: &SourceBuffer) -> Option<YamlTabIndentation> {
        if let Some(tab) = self.tab_indentation {
            return Some(tab);
        }
        self.lines.iter().find_map(|line| {
            let text = source.slice(line.content);
            tab_in_indentation(text).map(|column| YamlTabIndentation {
                line_index: line.index,
                column,
            })
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct YamlTabIndentation {
    pub line_index: usize,
    pub column: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct YamlScannedLine {
    pub index: usize,
    pub full: Span,
    pub content: Span,
    pub ending: LineEnding,
    /// Leading spaces, excluding any UTF-8 byte order mark.
    pub indent: usize,
    pub kind: YamlLineKind,
    pub indicators: Vec<YamlIndicator>,
    pub properties: Vec<YamlPropertyToken>,
    pub scalar: Option<YamlScalarToken>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YamlLineKind {
    Blank,
    Comment,
    Directive,
    DocumentMarker,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct YamlIndicator {
    pub kind: YamlIndicatorKind,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YamlIndicatorKind {
    SequenceEntry,
    MappingValue,
    FlowSequenceStart,
    FlowSequenceEnd,
    FlowMappingStart,
    FlowMappingEnd,
    FlowEntrySeparator,
    ExplicitKey,
    BlockScalarHeader,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct YamlPropertyToken {
    pub kind: YamlPropertyTokenKind,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YamlPropertyTokenKind {
    Tag,
    Anchor,
    Alias,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct YamlScalarToken {
    pub kind: YamlScalarTokenKind,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YamlScalarTokenKind {
    Plain,
    SingleQuoted,
    DoubleQuoted,
    BlockScalarHeader,
}

pub fn scan_yaml_lines(source: &SourceBuffer, range: Span) -> YamlLineScan {
    let indices = source.line_indices(range);
    let mut lines = Vec::with_capacity(indices.len());
    let mut tab_indentation = None;

    for index in indices.clone() {
        let line = source.lines[index];
        let text = source.line_text(index);
        if tab_indentation.is_none()
            && let Some(column) = tab_in_indentation(text)
        {
            tab_indentation = Some(YamlTabIndentation {
                line_index: index,
                column,
            });
        }
        lines.push(YamlScannedLine::scan(
            index,
            line.full.into(),
            line.text.into(),
            line.ending,
            text,
        ));
    }

    YamlLineScan {
        range,
        start_line: indices.start,
        end_line: indices.end,
        source_scans: 1,
        scanned_lines: lines.len(),
        tab_indentation,
        lines,
    }
}

fn classify_line(body: &str) -> YamlLineKind {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        YamlLineKind::Blank
    } else if document_marker_prefix(body).is_some() {
        YamlLineKind::DocumentMarker
    } else if trimmed
        .strip_prefix('#')
        .is_some_and(|rest| rest.trim_start().starts_with("fmt:"))
        || trimmed.starts_with("%YAML ")
        || trimmed.starts_with("%TAG ")
    {
        YamlLineKind::Directive
    } else if trimmed.starts_with('#') {
        YamlLineKind::Comment
    } else {
        YamlLineKind::Other
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DocumentMarkerKind {
    Start,
    End,
}

// Only column one can start a document marker. With indentation these
// characters can begin a plain value inside a collection.
pub(super) fn document_marker_prefix(text: &str) -> Option<(DocumentMarkerKind, usize)> {
    let (marker, rest) = text.split_at_checked(3)?;
    let kind = match marker {
        "---" => DocumentMarkerKind::Start,
        "..." => DocumentMarkerKind::End,
        _ => return None,
    };
    rest.as_bytes()
        .first()
        .is_none_or(u8::is_ascii_whitespace)
        .then_some((kind, marker.len()))
}

// Only whole-line consumers skip the prefix. A node inside a line can
// legitimately start with the same three characters.
pub(super) fn line_token_start(text: &str) -> usize {
    let body = text.strip_prefix('\u{feff}').unwrap_or(text);
    let bom = text.len() - body.len();
    bom + document_marker_prefix(body).map_or(0, |(_, end)| end)
}

impl YamlScannedLine {
    fn scan(index: usize, full: Span, content: Span, ending: LineEnding, text: &str) -> Self {
        let body = text.strip_prefix('\u{feff}').unwrap_or(text);
        let indent = leading_spaces(body);
        let kind = classify_line(body);
        let mut indicators = Vec::new();
        let mut properties = Vec::new();
        let mut scalar = None;
        for token in Tokens::new(text, line_token_start(text)) {
            let span = Span::new(
                content.start + token.span.start,
                content.start + token.span.end,
            );
            match token.kind {
                TokenKind::Indicator(kind) => {
                    indicators.push(YamlIndicator {
                        kind,
                        span: Span::new(span.start, span.start + 1),
                    });
                    if token.depth == 0 {
                        match kind {
                            YamlIndicatorKind::MappingValue => scalar = None,
                            YamlIndicatorKind::BlockScalarHeader => {
                                scalar = Some(YamlScalarToken {
                                    kind: YamlScalarTokenKind::BlockScalarHeader,
                                    span,
                                });
                            }
                            YamlIndicatorKind::FlowSequenceStart
                            | YamlIndicatorKind::FlowMappingStart => {
                                // The public line scan exposes a collection as one raw value.
                                scalar = Some(YamlScalarToken {
                                    kind: YamlScalarTokenKind::Plain,
                                    span: Span::new(span.start, content.end),
                                });
                            }
                            YamlIndicatorKind::FlowSequenceEnd
                            | YamlIndicatorKind::FlowMappingEnd => {
                                if let Some(value) = &mut scalar {
                                    value.span.end = span.end;
                                }
                            }
                            YamlIndicatorKind::SequenceEntry
                            | YamlIndicatorKind::ExplicitKey
                            | YamlIndicatorKind::FlowEntrySeparator => {}
                        }
                    }
                }
                TokenKind::Property(kind) => properties.push(YamlPropertyToken { kind, span }),
                TokenKind::Scalar(kind) if token.depth == 0 => {
                    scalar = Some(YamlScalarToken { kind, span });
                }
                TokenKind::Comment => break,
                TokenKind::Scalar(_) => {}
            }
        }
        Self {
            index,
            full,
            content,
            ending,
            indent,
            kind,
            indicators,
            properties,
            scalar,
        }
    }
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
    let column = indentation(text);
    (text.as_bytes().get(column) == Some(&b'\t')).then_some(column)
}
