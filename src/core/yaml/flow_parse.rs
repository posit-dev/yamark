//! Recognition and parsing of YAML flow collections.

use super::policy::{flow_token_requires_source, name_has_punctuation};
use super::scalar::{empty_scalar_semantic_with_tag, scalar_semantic_with_tag_and_style};
use super::syntax::{FlowCollectionBlock, scalar_metadata, scalar_style, trim_span_ascii};
use crate::core::directives::{StateId, TemplateDelimiter};
use crate::core::source::{SourceBuffer, SourceSpan, Span};
use crate::core::yaml_model::{
    YamlAlias, YamlAstKind, YamlAstNode, YamlDocumentAst, YamlFlowMapping, YamlFlowPair,
    YamlFlowSequence, YamlNodeId, YamlScalar, YamlScalarStyle, YamlTrivia, YamlTriviaKind,
};
use crate::core::yaml_scan::tokens::{TokenKind, Tokens};
use crate::core::yaml_scan::{YamlIndicatorKind as Indicator, YamlPropertyTokenKind as Property};

pub(super) fn parse_flow_collection(
    source: &SourceBuffer,
    ast: &mut YamlDocumentAst,
    state: StateId,
    template_delimiters: &[TemplateDelimiter],
    block: FlowCollectionBlock,
) -> Option<YamlNodeId> {
    let collection = trim_span_ascii(source, block.collection);
    let text = source.slice(collection);
    if !text.starts_with(['[', '{']) {
        return None;
    }
    let metadata = scalar_metadata(source, block.value);

    let checkpoint = ast.nodes.len();
    let parsed = {
        let mut parser = FlowParser {
            text,
            base: collection.start,
            pos: 0,
            ast,
            state,
            tokens: Tokens::new(text, 0)
                .with_templates(template_delimiters)
                .peekable(),
            multiline: text.contains(['\r', '\n']),
            keep_source: false,
            inner_trivia: Vec::new(),
        };
        let id = parser.parse_value();
        parser.skip_trivia();
        id.filter(|_| parser.pos == parser.text.len())
            .map(|id| (id, !parser.inner_trivia.is_empty(), parser.keep_source))
    };
    let Some((id, has_inner_trivia, keep_source)) = parsed else {
        ast.nodes.truncate(checkpoint);
        return None;
    };

    let node = ast.node_mut(id);
    node.span = SourceSpan::new(block.span);
    // Keep the complete source collection, including nested aliases. Its
    // parsed nodes still participate in verification of newly compacted YAML.
    if metadata
        .anchor
        .is_some_and(|span| name_has_punctuation(source.slice(span)))
        || keep_source
    {
        node.require_parent_entry_preservation();
    }
    match &mut node.kind {
        YamlAstKind::FlowSequence(sequence) => {
            sequence.value = SourceSpan::new(block.value);
            sequence.tag = metadata.tag.map(SourceSpan::new);
            sequence.anchor = metadata.anchor.map(SourceSpan::new);
            sequence.trailing_comment = block.trailing_comment.map(SourceSpan::new);
            sequence.has_inner_trivia = has_inner_trivia;
        }
        YamlAstKind::FlowMapping(mapping) => {
            mapping.value = SourceSpan::new(block.value);
            mapping.tag = metadata.tag.map(SourceSpan::new);
            mapping.anchor = metadata.anchor.map(SourceSpan::new);
            mapping.trailing_comment = block.trailing_comment.map(SourceSpan::new);
            mapping.has_inner_trivia = has_inner_trivia;
        }
        _ => {
            ast.nodes.truncate(checkpoint);
            return None;
        }
    }
    Some(id)
}

struct FlowParser<'src, 'ast> {
    text: &'src str,
    base: usize,
    pos: usize,
    ast: &'ast mut YamlDocumentAst,
    state: StateId,
    tokens: std::iter::Peekable<Tokens<'src>>,
    multiline: bool,
    keep_source: bool,
    inner_trivia: Vec<YamlTrivia>,
}

#[derive(Debug, Clone, Copy)]
struct FlowNodeProperties {
    start: usize,
    tag: Option<Span>,
    anchor: Option<Span>,
}

impl FlowNodeProperties {
    fn empty_at(pos: usize) -> Self {
        Self {
            start: pos,
            tag: None,
            anchor: None,
        }
    }
}

impl FlowParser<'_, '_> {
    fn parse_value(&mut self) -> Option<YamlNodeId> {
        self.skip_trivia();
        let mut properties = FlowNodeProperties::empty_at(self.pos);
        loop {
            match self.peek()? {
                TokenKind::Property(Property::Tag) => properties.tag = Some(self.advance()?),
                TokenKind::Property(Property::Anchor) => properties.anchor = Some(self.advance()?),
                _ => break,
            }
            self.skip_trivia();
        }
        let id = match self.peek()? {
            TokenKind::Indicator(Indicator::FlowSequenceStart) => self.parse_sequence()?,
            TokenKind::Indicator(Indicator::FlowMappingStart) => self.parse_mapping()?,
            TokenKind::Scalar(_) => {
                let content = self.advance()?;
                return Some(self.push_flow_scalar(content, properties));
            }
            TokenKind::Property(Property::Alias) => {
                let value = self.advance()?;
                return Some(self.ast.push_node(YamlAstNode::semantic(
                    YamlAstKind::Alias(YamlAlias {
                        value: SourceSpan::new(value),
                        trailing_comment: None,
                    }),
                    value,
                    Vec::new(),
                    self.state,
                )));
            }
            TokenKind::Indicator(
                Indicator::MappingValue
                | Indicator::FlowEntrySeparator
                | Indicator::FlowSequenceEnd
                | Indicator::FlowMappingEnd,
            ) => return Some(self.push_empty_flow_scalar(properties)),
            _ => return None,
        };
        self.apply_node_properties(id, properties);
        Some(id)
    }

    // A sequence entry and a mapping key use the same grammar. Only after
    // consuming the complete node can a colon turn it into a pair.
    fn parse_pair(&mut self) -> Option<YamlFlowPair> {
        let start = self.pos;
        let explicit = self.take(Indicator::ExplicitKey);
        let key = self.parse_value()?;
        self.skip_trivia();
        let value = if self.take(Indicator::MappingValue) {
            Some(self.parse_value()?)
        } else if explicit {
            Some(self.push_empty_flow_scalar(FlowNodeProperties::empty_at(self.pos)))
        } else {
            None
        };
        Some(YamlFlowPair {
            key,
            value,
            explicit,
            source: SourceSpan::new(Span::new(self.base + start, self.base + self.pos)),
        })
    }

    fn parse_entries<T>(
        &mut self,
        close: Indicator,
        mut entry: impl FnMut(&mut Self) -> Option<T>,
    ) -> Option<Vec<T>> {
        self.advance()?;
        let mut entries = Vec::new();
        self.skip_trivia();
        while !self.take(close) {
            entries.push(entry(self)?);
            self.skip_trivia();
            if !self.take(Indicator::FlowEntrySeparator) {
                self.take(close).then_some(())?;
                break;
            }
            self.skip_trivia();
        }
        Some(entries)
    }

    fn parse_sequence(&mut self) -> Option<YamlNodeId> {
        let start = self.pos;
        let trivia_start = self.inner_trivia.len();
        let entries = self.parse_entries(Indicator::FlowSequenceEnd, |parser| {
            let start = parser.pos;
            let trivia = parser.inner_trivia.len();
            let pair = parser.parse_pair()?;
            if pair.value.is_none() {
                return Some(pair.key);
            }
            let id = parser.push_flow_mapping(start, vec![pair], false);
            parser.mark_flow_inner_trivia(id, trivia);
            Some(id)
        })?;
        let id = self.push_flow_sequence(start, entries);
        self.mark_flow_inner_trivia(id, trivia_start);
        Some(id)
    }

    fn parse_mapping(&mut self) -> Option<YamlNodeId> {
        let start = self.pos;
        let trivia_start = self.inner_trivia.len();
        let pairs = self.parse_entries(Indicator::FlowMappingEnd, |parser| {
            let mut pair = parser.parse_pair()?;
            if pair.value.is_none() {
                pair.value =
                    Some(parser.push_empty_flow_scalar(FlowNodeProperties::empty_at(parser.pos)));
            }
            Some(pair)
        })?;
        let id = self.push_flow_mapping(start, pairs, true);
        self.mark_flow_inner_trivia(id, trivia_start);
        Some(id)
    }

    fn push_flow_scalar(&mut self, content: Span, properties: FlowNodeProperties) -> YamlNodeId {
        let span = Span::new(self.base + properties.start, content.end);
        let value = self.source_slice(content);
        let style = scalar_style(value);
        let tag = properties.tag.map(|tag| self.source_slice(tag));
        let semantic = scalar_semantic_with_tag_and_style(value, tag, style);
        let node = YamlAstNode::semantic(
            YamlAstKind::Scalar(YamlScalar {
                style,
                semantic,
                value: SourceSpan::new(content),
                header: None,
                block_header: None,
                body: None,
                nested: None,
                tag: properties.tag.map(SourceSpan::new),
                anchor: properties.anchor.map(SourceSpan::new),
                trailing_comment: None,
            }),
            span,
            Vec::new(),
            self.state,
        );
        self.ast.push_node(node)
    }

    fn push_empty_flow_scalar(&mut self, properties: FlowNodeProperties) -> YamlNodeId {
        let value = Span::empty(self.base + self.pos);
        let span = Span::new(self.base + properties.start, value.end);
        let node = YamlAstNode::semantic(
            YamlAstKind::Scalar(YamlScalar {
                style: YamlScalarStyle::Plain,
                semantic: empty_scalar_semantic_with_tag(
                    properties.tag.map(|tag| self.source_slice(tag)),
                ),
                value: SourceSpan::new(value),
                header: None,
                block_header: None,
                body: None,
                nested: None,
                tag: properties.tag.map(SourceSpan::new),
                anchor: properties.anchor.map(SourceSpan::new),
                trailing_comment: None,
            }),
            span,
            Vec::new(),
            self.state,
        );
        self.ast.push_node(node)
    }

    fn push_flow_sequence(&mut self, start: usize, entries: Vec<YamlNodeId>) -> YamlNodeId {
        let value = Span::new(self.base + start, self.base + self.pos);
        self.ast.push_node(YamlAstNode::semantic(
            YamlAstKind::FlowSequence(YamlFlowSequence {
                value: SourceSpan::new(value),
                entries: entries.into_boxed_slice(),
                tag: None,
                anchor: None,
                trailing_comment: None,
                has_inner_trivia: false,
                inner_trivia: Box::new([]),
            }),
            value,
            Vec::new(),
            self.state,
        ))
    }

    fn mark_flow_inner_trivia(&mut self, id: YamlNodeId, trivia_start: usize) {
        if self.inner_trivia.len() == trivia_start {
            return;
        }
        let inner_trivia = self.inner_trivia[trivia_start..]
            .to_vec()
            .into_boxed_slice();
        match &mut self.ast.node_mut(id).kind {
            YamlAstKind::FlowSequence(sequence) => {
                sequence.has_inner_trivia = true;
                sequence.inner_trivia = inner_trivia;
            }
            YamlAstKind::FlowMapping(mapping) => {
                mapping.has_inner_trivia = true;
                mapping.inner_trivia = inner_trivia;
            }
            _ => {}
        }
    }

    fn push_flow_mapping(
        &mut self,
        start: usize,
        pairs: Vec<YamlFlowPair>,
        braced: bool,
    ) -> YamlNodeId {
        let value = Span::new(self.base + start, self.base + self.pos);
        self.ast.push_node(YamlAstNode::semantic(
            YamlAstKind::FlowMapping(YamlFlowMapping {
                value: SourceSpan::new(value),
                pairs: pairs.into_boxed_slice(),
                braced,
                tag: None,
                anchor: None,
                trailing_comment: None,
                has_inner_trivia: false,
                inner_trivia: Box::new([]),
            }),
            value,
            Vec::new(),
            self.state,
        ))
    }

    fn apply_node_properties(&mut self, id: YamlNodeId, properties: FlowNodeProperties) {
        if properties.tag.is_none() && properties.anchor.is_none() {
            return;
        }

        let start = self.base + properties.start;
        let node = self.ast.node_mut(id);
        node.span.set_start(start);
        match &mut node.kind {
            YamlAstKind::FlowSequence(sequence) => {
                sequence.tag = properties.tag.map(SourceSpan::new);
                sequence.anchor = properties.anchor.map(SourceSpan::new);
                sequence.value.set_start(start);
            }
            YamlAstKind::FlowMapping(mapping) => {
                mapping.tag = properties.tag.map(SourceSpan::new);
                mapping.anchor = properties.anchor.map(SourceSpan::new);
                mapping.value.set_start(start);
            }
            _ => {}
        }
    }

    fn source_slice(&self, span: Span) -> &str {
        &self.text[span.start - self.base..span.end - self.base]
    }

    fn peek(&mut self) -> Option<TokenKind> {
        self.tokens.peek().map(|token| token.kind)
    }

    fn advance(&mut self) -> Option<Span> {
        let token = self.tokens.next()?;
        self.pos = token.span.end;
        self.keep_source |= flow_token_requires_source(self.text, self.multiline, &token);
        Some(Span::new(
            self.base + token.span.start,
            self.base + token.span.end,
        ))
    }

    fn take(&mut self, kind: Indicator) -> bool {
        if self.peek() != Some(TokenKind::Indicator(kind)) {
            return false;
        }
        self.advance();
        true
    }

    fn skip_trivia(&mut self) {
        loop {
            let end = self
                .tokens
                .peek()
                .map_or(self.text.len(), |token| token.span.start);
            let mut gap = &self.text[self.pos..end];
            // Only a complete line inside the gap is a blank. The first
            // newline terminates the preceding token's line.
            let mut first = true;
            while let Some(offset) = gap.find(['\n', '\r']) {
                let newline = if gap[offset..].starts_with("\r\n") {
                    2
                } else {
                    1
                };
                let start = self.base + end - gap.len();
                gap = &gap[offset + newline..];
                if !first {
                    self.inner_trivia.push(YamlTrivia {
                        kind: YamlTriviaKind::Blank,
                        span: SourceSpan::new(Span::new(start, self.base + end - gap.len())),
                    });
                }
                first = false;
            }
            self.pos = end;
            if self.peek() != Some(TokenKind::Comment) {
                break;
            }
            let span = self.advance().expect("peeked comment");
            self.inner_trivia.push(YamlTrivia {
                kind: YamlTriviaKind::Comment,
                span: SourceSpan::new(span),
            });
        }
    }
}
