use std::num::NonZeroU32;

use crate::core::lines::text_lines;

pub const MAX_SOURCE_SPAN_OFFSET: usize = u32::MAX as usize - 1;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    pub const fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    pub const fn empty(at: usize) -> Self {
        Self { start: at, end: at }
    }

    pub const fn len(self) -> usize {
        self.end.saturating_sub(self.start)
    }

    pub const fn is_empty(self) -> bool {
        self.start == self.end
    }

    pub const fn start(self) -> usize {
        self.start
    }

    pub const fn end(self) -> usize {
        self.end
    }

    pub fn slice(self, source: &str) -> &str {
        &source[self.start..self.end]
    }
}

/// Compact byte offsets into a source buffer. Spans do not borrow or identify
/// a buffer; callers supply the corresponding source when accessing text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SourceSpan {
    start_plus_one: NonZeroU32,
    end: u32,
}

impl SourceSpan {
    pub(crate) fn new(span: Span) -> Self {
        assert!(
            span.start <= span.end,
            "source span start must not exceed end"
        );
        assert!(
            span.end <= MAX_SOURCE_SPAN_OFFSET,
            "source span exceeds u32::MAX bytes"
        );
        Self {
            start_plus_one: NonZeroU32::new(span.start as u32 + 1)
                .expect("source span start offset is stored one-based"),
            end: span.end as u32,
        }
    }

    pub(crate) fn empty(at: usize) -> Self {
        Self::new(Span::empty(at))
    }

    pub const fn span(self) -> Span {
        Span {
            start: self.start(),
            end: self.end as usize,
        }
    }

    pub const fn start(self) -> usize {
        self.start_plus_one.get() as usize - 1
    }

    pub const fn end(self) -> usize {
        self.end as usize
    }

    pub const fn len(self) -> usize {
        self.end.saturating_sub(self.start() as u32) as usize
    }

    pub const fn is_empty(self) -> bool {
        self.start() == self.end as usize
    }

    pub(crate) fn set_start(&mut self, start: usize) {
        assert!(
            start <= self.end as usize,
            "source span start must not exceed end"
        );
        assert!(
            start <= MAX_SOURCE_SPAN_OFFSET,
            "source span start exceeds supported maximum"
        );
        self.start_plus_one = NonZeroU32::new(start as u32 + 1)
            .expect("source span start offset is stored one-based");
    }

    pub fn as_str(self, source: &SourceBuffer) -> &str {
        source.slice(self)
    }
}

impl From<SourceSpan> for Span {
    fn from(span: SourceSpan) -> Self {
        span.span()
    }
}

impl From<std::ops::Range<usize>> for Span {
    fn from(value: std::ops::Range<usize>) -> Self {
        Self::new(value.start, value.end)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEnding {
    Lf,
    Crlf,
    Cr,
    None,
}

impl LineEnding {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::Crlf => "\r\n",
            Self::Cr => "\r",
            Self::None => "",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Line {
    pub full: SourceSpan,
    pub text: SourceSpan,
    pub ending: LineEnding,
}

#[derive(Debug, Clone, Copy)]
enum DiagnosticOrigin {
    Lines {
        line: usize,
        first_column: usize,
        continuation_column: usize,
    },
    Decoded {
        line: usize,
        column: usize,
    },
}

#[derive(Debug, Clone)]
pub struct SourceBuffer {
    text: String,
    origin: DiagnosticOrigin,
    pub bom: Option<Span>,
    pub lines: Vec<Line>,
    pub dominant_line_ending: LineEnding,
}

impl SourceBuffer {
    pub fn new(text: String) -> Self {
        let bom = text
            .starts_with('\u{feff}')
            .then_some(Span::new(0, '\u{feff}'.len_utf8()));
        let mut lines = Vec::new();
        let mut counts = [0usize; 3];
        for line in text_lines(&text) {
            let ending = match line.newline {
                "\n" => {
                    counts[0] += 1;
                    LineEnding::Lf
                }
                "\r\n" => {
                    counts[1] += 1;
                    LineEnding::Crlf
                }
                "\r" => {
                    counts[2] += 1;
                    LineEnding::Cr
                }
                _ => LineEnding::None,
            };
            lines.push(Line {
                full: SourceSpan::new(Span::new(
                    line.body_start,
                    line.body_start + line.full.len(),
                )),
                text: SourceSpan::new(Span::new(
                    line.body_start,
                    line.body_start + line.body.len(),
                )),
                ending,
            });
        }

        let dominant_line_ending = if counts[1] > counts[0] && counts[1] >= counts[2] {
            LineEnding::Crlf
        } else if counts[2] > counts[0] && counts[2] > counts[1] {
            LineEnding::Cr
        } else if counts[0] > 0 {
            LineEnding::Lf
        } else {
            LineEnding::None
        };

        Self {
            text,
            origin: DiagnosticOrigin::Lines {
                line: 1,
                first_column: 1,
                continuation_column: 1,
            },
            bom,
            lines,
            dominant_line_ending,
        }
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// A buffer holding text that does not start the input, such as a
    /// container's dedented content. A leading U+FEFF is text, not a BOM.
    pub(crate) fn nested(text: String) -> Self {
        Self {
            bom: None,
            ..Self::new(text)
        }
    }

    /// Dedenting or trimming a fence retains physical line boundaries.
    /// Inside a decoded value, descendants still refer to the same value.
    pub(crate) fn nested_lines(&self, text: String, start: usize, indent: usize) -> Self {
        let origin = match self.origin {
            DiagnosticOrigin::Decoded { .. } => self.origin,
            DiagnosticOrigin::Lines {
                continuation_column,
                ..
            } => {
                let (line, column) = self.line_column_at_byte(start);
                // A key before the value shifts only its first line. A
                // stripped block margin shifts every line.
                DiagnosticOrigin::Lines {
                    line,
                    first_column: column + indent,
                    continuation_column: continuation_column + indent,
                }
            }
        };
        Self {
            origin,
            ..Self::nested(text)
        }
    }

    /// Escapes can create lines that do not exist in the input. Point
    /// diagnostics at the opening quote while keeping byte spans local.
    pub(crate) fn decoded_value(&self, text: String, start: usize) -> Self {
        let (line, column) = self.line_column_at_byte(start);
        Self {
            origin: DiagnosticOrigin::Decoded { line, column },
            ..Self::nested(text)
        }
    }

    pub(crate) fn into_string(self) -> String {
        self.text
    }

    pub fn slice(&self, span: impl Into<Span>) -> &str {
        span.into().slice(&self.text)
    }

    pub fn line_text(&self, index: usize) -> &str {
        self.slice(self.lines[index].text)
    }

    pub fn line_full(&self, index: usize) -> &str {
        self.slice(self.lines[index].full)
    }

    /// Indices of the physical lines covered by a source span. A span
    /// ending at the next line's first byte excludes that line.
    pub(crate) fn line_indices(&self, range: Span) -> std::ops::Range<usize> {
        let start = self
            .lines
            .partition_point(|line| line.full.end() <= range.start);
        let end = self
            .lines
            .partition_point(|line| line.full.start() < range.end);
        start..end
    }

    pub fn line_at_byte(&self, byte: usize) -> usize {
        match self
            .lines
            .binary_search_by_key(&byte, |line| line.full.start())
        {
            Ok(index) => index,
            Err(index) => index.saturating_sub(1),
        }
    }

    pub fn line_column_at_byte(&self, byte: usize) -> (usize, usize) {
        let line_index = self.line_at_byte(byte);
        let (first_line, start_column) = match self.origin {
            DiagnosticOrigin::Lines {
                line,
                first_column,
                continuation_column,
            } => (
                line,
                if line_index == 0 {
                    first_column
                } else {
                    continuation_column
                },
            ),
            DiagnosticOrigin::Decoded { line, column } => return (line, column),
        };
        let line = self.lines.get(line_index).copied().unwrap_or(Line {
            full: SourceSpan::empty(0),
            text: SourceSpan::empty(0),
            ending: LineEnding::None,
        });
        let preceding = self.text[line.text.start().min(byte)..byte.min(line.text.end())]
            .chars()
            .count();
        (first_line + line_index, start_column + preceding)
    }
}
