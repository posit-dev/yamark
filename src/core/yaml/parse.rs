//! Block mappings, sequences, scalar nodes, and source-preserving parse boundaries.

use std::borrow::Cow;

use super::YamlParser;
use super::block_scalar::markdown_scalar_source;
use super::flow_parse::parse_flow_collection;
use super::inline::yaml_node_is_block_collection;
use super::policy::{name_has_punctuation, yaml_scalar_is_markdown_target};
use super::scalar::{scalar_semantic_with_tag, scalar_semantic_with_tag_and_style};
use super::syntax::{
    BlockScalar, FlowCollapseHint, FlowCollapseRest, FlowCollectionBlock, FlowCollectionScan,
    FlowEntry, LineValue, PlainScalarContinuation, PlainScalarExtension, QuotedScalarBlock,
    alias_scalar, block_scalar_at, block_scalar_at_value, block_scalar_style,
    compact_nested_document_index, compact_sequence_marker_at, document_marker_line_info,
    explicit_indicator_at, explicit_key_line, explicit_value_line,
    flow_collapse_hint_from_standalone_opener, flow_collection_block_from_value,
    flow_collection_directive_target, flow_entry_at, indentation, mapping_colon_at,
    mapping_colon_from, plain_scalar_comment_start, plain_scalar_continuation_line,
    quoted_scalar_block_from_value, scalar_content_flow_collection_target, scalar_metadata,
    scalar_style, sequence_line, skip_ascii_whitespace, split_line_value_comment,
    starts_with_colon_name, tab_in_indentation, tab_indented_block_at, trim_span_ascii,
    yaml_error_at, yaml_scan_has_active_fmt_directive,
};
use crate::config::Config;
use crate::core::directives::{DirectiveState, DirectiveTargetKind, StateId, missing_table_target};
use crate::core::source::{SourceSpan, Span};
use crate::core::yaml_model::{
    YamlAlias, YamlAstKind, YamlAstNode, YamlMapping, YamlMappingPair, YamlNodeId, YamlOpaque,
    YamlOpaqueReason, YamlScalar, YamlScalarSemantic, YamlScalarStyle, YamlSequence,
    YamlSequenceItem, YamlSequenceSection, YamlSequenceStyle, YamlTrivia, YamlTriviaKind,
};
use crate::core::yaml_scan::scan_yaml_lines;
use crate::diagnostic::{Result, YamarkError};

fn trivia_has_document_marker(trivia: &[YamlTrivia]) -> bool {
    last_document_marker(trivia).is_some()
}

fn last_document_marker(trivia: &[YamlTrivia]) -> Option<Span> {
    trivia
        .iter()
        .rfind(|trivia| trivia.kind == YamlTriviaKind::DocumentMarker)
        .map(|trivia| trivia.span.span())
}

pub(super) fn config_for_directive_state<'a>(
    config: &'a Config,
    state: &DirectiveState,
) -> Cow<'a, Config> {
    if state.template_delimiters == config.template_delimiters {
        return Cow::Borrowed(config);
    }
    let mut config = config.clone();
    config.template_delimiters = state.template_delimiters.clone();
    Cow::Owned(config)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EntryKind {
    ImplicitValue,
    ExplicitValue,
    SequenceItem,
}

pub(super) enum HeaderDirective {
    Table { byte: usize, compact: bool },
    Other,
}

struct EntryValue {
    node: YamlNodeId,
    end: usize,
    trailing_comment: Option<SourceSpan>,
    on_marker_line: bool,
}

enum MappingStart {
    Line {
        leading: Vec<YamlTrivia>,
        container_is_target: bool,
    },
    Inline {
        parent_indent: usize,
    },
}

enum BlockKey {
    Explicit,
    Implicit { colon: usize },
}

impl BlockKey {
    fn at(text: &str, indent: usize) -> Option<Self> {
        if explicit_key_line(text, indent).is_some() {
            Some(Self::Explicit)
        } else {
            mapping_colon_at(text, indent).map(|colon| Self::Implicit { colon })
        }
    }
}

impl<'src, 'cfg> YamlParser<'src, 'cfg> {
    pub(super) fn parse_block(
        &mut self,
        indent: usize,
        leading: Vec<YamlTrivia>,
        container_is_target: bool,
    ) -> Result<Option<YamlNodeId>> {
        if self.line >= self.end {
            self.unread_trivia(leading);
            return Ok(None);
        }

        if let Some(content_start) = self.document_marker_inline_content_start(&leading) {
            return self
                .parse_document_marker_inline_content(leading, content_start)
                .map(Some);
        }

        let text = self.source.line_text(self.line);
        if tab_in_indentation(text).is_some() {
            return self.parse_tab_indented_opaque(leading).map(Some);
        }
        let actual_indent = indentation(text);
        if actual_indent < indent {
            self.unread_trivia(leading);
            return Ok(None);
        }

        if text.starts_with('\u{feff}') {
            // A line-leading U+FEFF can be parsed as scalar or key content. Treating
            // its UTF-8 bytes as indentation can drop or reinterpret that content.
            return self.parse_bom_prefixed_opaque(leading).map(Some);
        }

        if let Some(hint) =
            flow_collapse_hint_from_standalone_opener(self.source, self.line, self.end, indent)
        {
            return self
                .parse_flow_collapse_hint_collection(indent, leading, hint, container_is_target)
                .map(Some);
        }

        if sequence_line(text, actual_indent).is_some() {
            return self
                .parse_sequence(
                    actual_indent,
                    self.source.lines[self.line].full.start(),
                    leading,
                )
                .map(Some);
        }

        if let Some(key) = BlockKey::at(text, actual_indent) {
            return self
                .parse_mapping(
                    actual_indent,
                    key,
                    MappingStart::Line {
                        leading,
                        container_is_target,
                    },
                )
                .map(Some);
        }

        let line_value = split_line_value_comment(
            text,
            actual_indent,
            self.source.lines[self.line].text.start(),
        );
        // Child blocks are entered at their parent's indentation plus one;
        // root blocks use zero. An explicit block-scalar indicator is relative
        // to that parent, even when the scalar header is indented farther.
        if let Some(block) = block_scalar_at_value(
            self.source,
            self.line,
            self.end,
            line_value,
            indent.saturating_sub(1),
        ) {
            let id = self.parse_block_scalar(block)?;
            self.ast.node_mut(id).leading_trivia = leading.into();
            return Ok(Some(id));
        }

        if let Some(block) = flow_collection_block_from_value(
            self.source,
            self.line,
            self.end,
            actual_indent,
            self.source.lines[self.line].full.start(),
        ) {
            return match block {
                FlowCollectionScan::Complete(block) => {
                    self.parse_flow_collection_block(block, leading)
                }
                FlowCollectionScan::Incomplete => self.parse_unclosed_flow(leading),
            }
            .map(Some);
        }

        self.parse_plain_scalar_line(leading, indent, line_value)
            .map(Some)
    }

    fn document_marker_inline_content_start(&self, leading: &[YamlTrivia]) -> Option<usize> {
        let marker_trivia = last_document_marker(leading)?;
        let line = self.source.lines.get(self.line)?;
        if marker_trivia.start != line.full.start() {
            return None;
        }
        let marker = document_marker_line_info(self.source.line_text(self.line))?;
        let content_start = marker.inline_content_start?;
        (marker_trivia.end == line.text.start() + content_start).then_some(content_start)
    }

    fn parse_document_marker_inline_content(
        &mut self,
        leading: Vec<YamlTrivia>,
        content_start: usize,
    ) -> Result<YamlNodeId> {
        let line = self.source.lines[self.line];
        let start = line.text.start() + content_start;
        if let Some(scan) =
            flow_collection_block_from_value(self.source, self.line, self.end, content_start, start)
        {
            match scan {
                FlowCollectionScan::Complete(block) => {
                    return self.parse_flow_collection_block(block, leading);
                }
                FlowCollectionScan::Incomplete => {
                    return self.parse_opaque_flow_node(Span::new(start, line.full.end()), leading);
                }
            }
        }

        let text = self.source.line_text(self.line);
        let id = if let Some(block) = block_scalar_at(self.source, self.line, self.end)
            && block.value.start == start
        {
            self.reject_same_line_yaml_directive(block.trailing_comment)?;
            let state = self
                .engine
                .state_for_yaml_node(&mut self.doc, DirectiveTargetKind::YamlScalar);
            self.validate_inline_scalar_directive_target(state, block.value)?;
            // Preserve the whole scalar. The marker already belongs to leading trivia.
            self.line = self.source.line_at_byte(block.full.end.saturating_sub(1)) + 1;
            self.ast.push_node(YamlAstNode::semantic(
                YamlAstKind::Opaque(YamlOpaque {
                    reason: YamlOpaqueReason::UnsupportedLine,
                }),
                Span::new(start, block.full.end),
                Vec::new(),
                state,
            ))
        } else {
            let line_value = split_line_value_comment(text, content_start, line.text.start());
            self.line += 1;
            self.push_scalar_line_with_comment(
                Span::new(start, line.full.end()),
                line_value.value,
                line_value.trailing_comment,
                PlainScalarContinuation::Root,
            )?
        };
        // Inline Markdown would also create a block header in this position.
        if self.doc.state(self.ast.node(id).state).markdown_target
            && text.starts_with("---")
            && text[content_start..].starts_with(['!', '&'])
        {
            return Err(yaml_error_at(
                self.source,
                start,
                "fmt: markdown cannot target a tagged or anchored scalar on a document marker line",
            ));
        }
        self.ast.node_mut(id).leading_trivia = leading.into();
        Ok(id)
    }

    fn parse_mapping(
        &mut self,
        indent: usize,
        mut key: BlockKey,
        start_kind: MappingStart,
    ) -> Result<YamlNodeId> {
        let line = self.source.lines[self.line];
        let mut start = line.full.start();
        let mut inline_parent = None;
        let (first_leading, container_is_target) = match start_kind {
            MappingStart::Line {
                leading,
                container_is_target,
            } => (leading, container_is_target),
            MappingStart::Inline { parent_indent } => {
                inline_parent = Some(parent_indent);
                start = line.text.start() + indent;
                (Vec::new(), true)
            }
        };
        let state = self.engine.state_for_yaml_block(
            &mut self.doc,
            container_is_target.then_some(DirectiveTargetKind::YamlMapping),
        );
        let node_leading = first_leading.clone();
        let mut leading = first_leading;
        let mut pairs = Vec::new();
        let mut column = indent;
        let first_target = self.markdown_targets.len();
        let end = loop {
            let pair = self.parse_block_pair(column, key, leading)?;
            let pair_end = pair.source.end();
            pairs.push(pair);
            leading = self.take_leading_trivia()?;
            if trivia_has_document_marker(&leading) || self.line >= self.end {
                break pair_end;
            }
            let text = self.source.line_text(self.line);
            if tab_in_indentation(text).is_some() {
                break pair_end;
            }
            // For a mapping after a marker, the first continuation establishes
            // the column for all remaining keys (also used by opener repair).
            if let Some(parent) = inline_parent.take() {
                column = indentation(text);
                if column <= parent {
                    break pair_end;
                }
            }
            let Some(next) = BlockKey::at(text, column) else {
                break pair_end;
            };
            key = next;
        };
        self.unread_trivia(leading);
        if self.doc.state(state).preserve {
            self.markdown_targets.truncate(first_target);
        }

        let id = self.ast.push_node(YamlAstNode::semantic(
            YamlAstKind::Mapping(YamlMapping {
                indent,
                pairs,
                tag: None,
                anchor: None,
                flow_collapse_hint: None,
            }),
            Span::new(start, end),
            node_leading,
            state,
        ));
        Ok(id)
    }

    fn parse_block_pair(
        &mut self,
        indent: usize,
        key: BlockKey,
        leading: Vec<YamlTrivia>,
    ) -> Result<YamlMappingPair> {
        let key_line = self.source.lines[self.line];
        let text = self.source.line_text(self.line);
        let (key, key_node, colon, kind) = match key {
            BlockKey::Implicit { colon } => {
                let start = key_line.text.start() + indent;
                let key = Span::new(start, start + text[indent..colon].trim_ascii_end().len());
                (
                    key,
                    self.push_mapping_key_node(key),
                    colon,
                    EntryKind::ImplicitValue,
                )
            }
            BlockKey::Explicit => {
                let start = skip_ascii_whitespace(text, indent + 1);
                let (key, key_node) = self.parse_explicit_key_node(indent, start)?;
                let between = self.take_leading_trivia()?;
                let colon = (self.line < self.end)
                    .then(|| explicit_value_line(self.source.line_text(self.line), indent))
                    .flatten();
                let Some(colon) = colon else {
                    self.unread_trivia(between);
                    let end = key_node
                        .map(|id| self.ast.node(id).span.end())
                        .unwrap_or_default()
                        .max(key_line.full.end());
                    let omitted = Span::empty(end);
                    let value = self.push_scalar_line_with_comment(
                        omitted,
                        omitted,
                        None,
                        PlainScalarContinuation::None,
                    )?;
                    return Ok(YamlMappingPair {
                        leading_trivia: leading.into(),
                        key: SourceSpan::new(key),
                        key_node,
                        colon: SourceSpan::empty(end),
                        line: SourceSpan::new(key_line.full.into()),
                        source: SourceSpan::new(Span::new(key_line.full.start(), end)),
                        explicit: true,
                        trailing_comment: None,
                        value: Some(value),
                    });
                };
                (key, key_node, colon, EntryKind::ExplicitValue)
            }
        };
        let line = self.source.lines[self.line];
        let marker = line.text.start() + colon;
        let entry = self.parse_entry_value(kind, indent, colon, &leading)?;
        Ok(YamlMappingPair {
            leading_trivia: leading.into(),
            key: SourceSpan::new(key),
            key_node,
            colon: SourceSpan::new(Span::new(marker, marker + 1)),
            line: SourceSpan::new(line.full.into()),
            source: SourceSpan::new(Span::new(key_line.full.start(), entry.end)),
            explicit: kind == EntryKind::ExplicitValue,
            trailing_comment: entry.trailing_comment,
            value: Some(entry.node),
        })
    }

    fn parse_explicit_key_node(
        &mut self,
        indent: usize,
        key_start: usize,
    ) -> Result<(Span, Option<YamlNodeId>)> {
        let line = self.source.lines[self.line];
        let text = self.source.line_text(self.line);
        let key_value = split_line_value_comment(text, key_start, line.text.start());
        self.reject_same_line_yaml_directive(key_value.trailing_comment)?;
        let key = trim_span_ascii(self.source, key_value.value);

        if let Some(block) = block_scalar_at(self.source, self.line, self.end) {
            let key_node = self.parse_block_scalar(block)?;
            self.validate_non_value_directive_target(key_node)?;
            // The node owns the full header line. The key starts after the
            // explicit marker, even when the block has no body.
            let key = Span::new(key.start, block.full.end);
            return Ok((key, Some(key_node)));
        }

        if let Some(block) = flow_collection_block_from_value(
            self.source,
            self.line,
            self.end,
            key_start,
            line.text.start() + key_start,
        )
        .and_then(FlowCollectionScan::complete)
        {
            let key_node = self.parse_flow_collection_block(block, Vec::new())?;
            let key = match &self.ast.node(key_node).kind {
                YamlAstKind::FlowSequence(sequence) => sequence.value.span(),
                YamlAstKind::FlowMapping(mapping) => mapping.value.span(),
                _ => self.ast.node(key_node).span.span(),
            };
            return Ok((key, Some(key_node)));
        }

        if let Some(key_node) = self.parse_compact_collection(indent, key_start)? {
            let key = self.ast.node(key_node).span.span();
            return Ok((key, Some(key_node)));
        }

        if !key.is_empty() {
            self.line += 1;
            return Ok((key, self.push_mapping_key_node(key)));
        }

        self.line += 1;
        let nested_leading = self.take_leading_trivia()?;
        if self.line < self.end && indentation(self.source.line_text(self.line)) > indent {
            let key_node = self.parse_block(indent + 1, nested_leading, false)?;
            if let Some(key_node) = key_node {
                let key = self.ast.node(key_node).span.span();
                return Ok((key, Some(key_node)));
            }
        } else {
            self.unread_trivia(nested_leading);
        }

        Ok((key, None))
    }

    // A dash and either explicit mapping indicator can introduce a compact
    // collection. In "? ? token", the inner question mark starts a mapping
    // with an omitted value, even though there is no colon on the line.
    fn parse_compact_collection(
        &mut self,
        parent_indent: usize,
        column: usize,
    ) -> Result<Option<YamlNodeId>> {
        let text = self.source.line_text(self.line);
        if compact_sequence_marker_at(text, column).is_some() {
            let start = self.source.lines[self.line].text.start() + column;
            return self.parse_sequence(column, start, Vec::new()).map(Some);
        }
        let key = if explicit_indicator_at(text, column, b'?').is_some() {
            BlockKey::Explicit
        } else if let Some(colon) = mapping_colon_from(text, column) {
            BlockKey::Implicit { colon }
        } else {
            return Ok(None);
        };
        self.parse_mapping(column, key, MappingStart::Inline { parent_indent })
            .map(Some)
    }

    // All three block entry forms share the same value and header ownership.
    // Only a mapping value can own an indentless list.
    fn parse_entry_value(
        &mut self,
        kind: EntryKind,
        indent: usize,
        marker: usize,
        leading: &[YamlTrivia],
    ) -> Result<EntryValue> {
        let marker_disabled = self.engine.formatting_disabled();
        let line = self.source.lines[self.line];
        let text = self.source.line_text(self.line);
        let start = skip_ascii_whitespace(text, marker + 1);
        let value = split_line_value_comment(text, start, line.text.start());
        // A dash or colon can introduce another mapping on the same line.
        // Its innermost entry owns the trailing comment.
        let mut trailing_comment = None;
        let mut on_marker_line = true;
        let node = if let Some(block) =
            quoted_scalar_block_from_value(self.source, self.line, self.end, value)
        {
            self.parse_quoted_scalar_block(block)?
        } else if let Some(id) = self.parse_entry_flow(kind, start, indent)? {
            id
        } else if let Some(block) =
            block_scalar_at_value(self.source, self.line, self.end, value, indent)
        {
            on_marker_line = false;
            self.parse_block_scalar(block)?
        } else if kind != EntryKind::ImplicitValue
            && let Some(id) = self.parse_compact_collection(indent, start)?
        {
            id
        } else {
            on_marker_line = false;
            let metadata = scalar_metadata(self.source, value.value);
            self.line += 1;
            if metadata.content.is_empty() {
                trailing_comment = value.trailing_comment;
                let inline_directive =
                    self.apply_same_line_yaml_directive(&text[..indent], trailing_comment)?;
                let target = inline_directive.is_some()
                    || leading.iter().any(|t| t.kind == YamlTriviaKind::Directive);
                let child = self.parse_entry_child(kind, indent, target)?;
                // A header directive belongs to this sequence. Only a
                // standalone table directive may wait for a later sequence.
                if let Some(HeaderDirective::Table { byte, compact }) = inline_directive
                    && !matches!(
                        child.map(|id| &self.ast.node(id).kind),
                        Some(YamlAstKind::Sequence(_) | YamlAstKind::FlowSequence(_))
                    )
                {
                    return Err(yaml_error_at(
                        self.source,
                        byte,
                        missing_table_target(compact),
                    ));
                }
                if let Some(id) = child {
                    if metadata.anchor.is_some() || metadata.tag.is_some() {
                        self.attach_node_properties(id, metadata.tag, metadata.anchor);
                    }
                    id
                } else {
                    // With no child, an ordinary comment belongs to the scalar
                    // even if it is empty. A directive must stay on the marker.
                    let comment = if inline_directive.is_some() {
                        None
                    } else {
                        trailing_comment.take()
                    };
                    self.push_scalar_line_with_comment(
                        line.full.into(),
                        value.value,
                        comment,
                        PlainScalarContinuation::None,
                    )?
                }
            } else {
                let scalar = self.push_scalar_line_with_comment(
                    line.full.into(),
                    value.value,
                    value.trailing_comment,
                    PlainScalarContinuation::Nested {
                        parent_indent: indent,
                    },
                )?;
                // An unsupported alias must not turn into a quoted string.
                if kind == EntryKind::SequenceItem
                    && value.trailing_comment.is_some()
                    && self.source.slice(metadata.content).starts_with('*')
                    && matches!(self.ast.node(scalar).kind, YamlAstKind::Scalar(_))
                {
                    self.ast
                        .node_mut(scalar)
                        .require_parent_entry_preservation();
                }
                scalar
            }
        };
        if marker_disabled && yaml_node_is_block_collection(&self.ast, node) {
            self.ast.node_mut(node).require_parent_header_preservation();
        } else {
            self.preserve_entry_header(node, line.full.into(), trailing_comment);
        }
        Ok(EntryValue {
            node,
            end: self.ast.node(node).span.end(),
            trailing_comment: trailing_comment.map(SourceSpan::new),
            on_marker_line,
        })
    }

    fn parse_entry_child(
        &mut self,
        kind: EntryKind,
        indent: usize,
        container_is_target: bool,
    ) -> Result<Option<YamlNodeId>> {
        if kind != EntryKind::SequenceItem
            && let Some(hint) =
                flow_collapse_hint_from_standalone_opener(self.source, self.line, self.end, indent)
        {
            return self
                .parse_flow_collapse_hint_collection(indent, Vec::new(), hint, container_is_target)
                .map(Some);
        }

        // Taking trivia applies directives. Look past comments without
        // consuming them until we know they lead to a child of this entry.
        // A document marker ends the search, even before an indentless list.
        let Some(text) = (self.line..self.end)
            .map(|line| self.source.line_text(line))
            .find(|text| {
                let body = text.trim_start_matches(' ');
                !body.is_empty() && !body.starts_with('#')
            })
        else {
            return Ok(None);
        };
        let indentless = kind != EntryKind::SequenceItem && sequence_line(text, indent).is_some();
        if !indentless && indentation(text) <= indent && tab_in_indentation(text).is_none() {
            return Ok(None);
        }
        let leading = self.take_leading_trivia()?;
        self.parse_block(
            if indentless { indent } else { indent + 1 },
            leading,
            container_is_target,
        )
    }

    fn attach_node_properties(&mut self, id: YamlNodeId, tag: Option<Span>, anchor: Option<Span>) {
        let tag = tag.map(SourceSpan::new);
        let anchor = anchor.map(SourceSpan::new);
        let node = self.ast.node_mut(id);
        match &mut node.kind {
            YamlAstKind::Mapping(mapping) => {
                mapping.tag = tag;
                mapping.anchor = anchor;
            }
            YamlAstKind::Sequence(sequence) => {
                sequence.tag = tag;
                sequence.anchor = anchor;
            }
            YamlAstKind::FlowMapping(mapping) => {
                mapping.tag = tag.or(mapping.tag);
                mapping.anchor = anchor.or(mapping.anchor);
            }
            YamlAstKind::FlowSequence(sequence) => {
                sequence.tag = tag.or(sequence.tag);
                sequence.anchor = anchor.or(sequence.anchor);
            }
            YamlAstKind::Scalar(scalar) => {
                scalar.tag = tag.or(scalar.tag);
                scalar.anchor = anchor.or(scalar.anchor);
                let metadata = scalar_metadata(self.source, scalar.value);
                scalar.semantic = scalar_semantic_with_tag_and_style(
                    self.source.slice(metadata.content),
                    scalar.tag.map(|tag| self.source.slice(tag)),
                    scalar.style,
                );
            }
            YamlAstKind::Empty | YamlAstKind::Alias(_) | YamlAstKind::Opaque(_) => {}
        }
        // Keep both lines when moving it would separate the anchor from its tag
        // or reformat a collection whose anchor contains punctuation.
        let flow_properties = match &node.kind {
            YamlAstKind::FlowMapping(mapping) => Some((mapping.tag, mapping.anchor)),
            YamlAstKind::FlowSequence(sequence) => Some((sequence.tag, sequence.anchor)),
            _ => None,
        };
        if let Some((tag, Some(anchor))) = flow_properties
            && (tag.is_some() || name_has_punctuation(self.source.slice(anchor)))
        {
            node.require_parent_entry_preservation();
        }
        if tag.is_some() {
            self.record_markdown_target(id);
        }
    }

    fn preserve_entry_header(
        &mut self,
        value: YamlNodeId,
        parent_line: Span,
        parent_comment: Option<Span>,
    ) {
        let node = self.ast.node(value);
        let colon_name_below = node.span.start() >= parent_line.end
            && starts_with_colon_name(self.source.slice(node.span).trim_ascii_start());
        let YamlAstKind::Scalar(scalar) = &node.kind else {
            // Aliases and flow collections normally move onto the parent's
            // line. Keep the entry if this would displace a comment or
            // introduce an unsupported colon-bearing mapping value.
            if node.span.start() >= parent_line.end
                && matches!(
                    node.kind,
                    YamlAstKind::FlowSequence(_)
                        | YamlAstKind::FlowMapping(_)
                        | YamlAstKind::Alias(_)
                )
                && (parent_comment.is_some() || !node.leading_trivia.is_empty() || colon_name_below)
            {
                self.ast.node_mut(value).require_parent_entry_preservation();
            }
            return;
        };
        let state = self.doc.state(node.state);
        // The structural flag reads `markdown_target` and `embedded_formatter`
        // once, at parse time. A late refresh cannot clear it, which is sound
        // only because `file_scope_delta` never sets either field: both come
        // from `scope=next` directives. Revisit this if a file-scoped target or
        // embedded-formatter directive is added.
        if scalar.value.start() < parent_line.end
            || state.embedded_formatter.is_some()
            || yaml_scalar_is_markdown_target(self.source, state, scalar)
        {
            return;
        }
        let parent_properties = [scalar.tag, scalar.anchor]
            .into_iter()
            .flatten()
            .any(|property| property.start() < parent_line.end);
        if parent_comment.is_none()
            && node.leading_trivia.is_empty()
            && !parent_properties
            && !colon_name_below
        {
            return;
        }
        // The scalar span starts below its parent entry. Keep the complete entry
        // when moving the value inline would lose its header or leading trivia.
        // Do this before container planning so compact layouts and indentation
        // propagation observe the same source-preservation boundary.
        self.ast.node_mut(value).require_parent_entry_preservation();
    }

    fn push_mapping_key_node(&mut self, key: Span) -> Option<YamlNodeId> {
        let key = trim_span_ascii(self.source, key);
        if key.is_empty() {
            return None;
        }

        let state = self.engine.state_for_node(&mut self.doc, false);
        let metadata = scalar_metadata(self.source, key);
        let template_spans_possible = self.template_spans_possible_for_state(state);
        if let Some(id) = parse_flow_collection(
            self.source,
            &mut self.ast,
            state,
            if template_spans_possible {
                &self.doc.state(state).template_delimiters
            } else {
                &[]
            },
            FlowCollectionBlock {
                span: key,
                value: key,
                collection: metadata.content,
                trailing_comment: None,
            },
        ) {
            return Some(id);
        }

        let source = self.source.slice(metadata.content).trim_ascii();
        if alias_scalar(source) {
            return Some(self.ast.push_node(YamlAstNode::semantic(
                YamlAstKind::Alias(YamlAlias {
                    value: SourceSpan::new(metadata.content),
                    trailing_comment: None,
                }),
                key,
                Vec::new(),
                state,
            )));
        }

        Some(self.ast.push_node(YamlAstNode::semantic(
            YamlAstKind::Scalar(YamlScalar {
                style: scalar_style(source),
                semantic: scalar_semantic_with_tag(
                    source,
                    metadata.tag.map(|tag| self.source.slice(tag)),
                ),
                value: SourceSpan::new(key),
                header: None,
                block_header: None,
                body: None,
                nested: None,
                tag: metadata.tag.map(SourceSpan::new),
                anchor: metadata.anchor.map(SourceSpan::new),
                trailing_comment: None,
            }),
            key,
            Vec::new(),
            state,
        )))
    }

    fn parse_sequence(
        &mut self,
        indent: usize,
        start: usize,
        node_leading: Vec<YamlTrivia>,
    ) -> Result<YamlNodeId> {
        let mut state = self
            .engine
            .state_for_yaml_block(&mut self.doc, Some(DirectiveTargetKind::YamlSequence));
        let mut section_state = state;
        let mut section_start = 0;
        let mut sections = Vec::new();
        let mut items = Vec::new();
        let mut leading = node_leading.clone();

        // The caller recognized the first dash. It may follow another
        // marker on the same line. All subsequent dashes start a line.
        let end = loop {
            let line = self.source.lines[self.line];
            let marker = line.text.start() + indent;
            let first_target = self.markdown_targets.len();
            let entry =
                self.parse_entry_value(EntryKind::SequenceItem, indent, indent, &leading)?;
            if self.doc.state(section_state).preserve {
                self.markdown_targets.truncate(first_target);
            }
            items.push(YamlSequenceItem {
                leading_trivia: leading.into(),
                marker: SourceSpan::new(Span::new(marker, marker + 1)),
                line: SourceSpan::new(line.full.into()),
                value_on_marker_line: entry.on_marker_line,
                trailing_comment: entry.trailing_comment,
                value: Some(entry.node),
            });
            leading = self.take_leading_trivia()?;
            if self.line >= self.end || trivia_has_document_marker(&leading) {
                break entry.end;
            }
            let text = self.source.line_text(self.line);
            if tab_in_indentation(text).is_some() || sequence_line(text, indent).is_none() {
                break entry.end;
            }
            if leading.iter().any(|t| t.kind == YamlTriviaKind::Directive) {
                // A sequence-level directive still targets the next group of
                // rows. Keeping the dashes together rules out partial compaction.
                self.record_sequence_section(
                    &mut sections,
                    section_start..items.len(),
                    section_state,
                );
                section_start = items.len();
                section_state = self
                    .engine
                    .state_for_yaml_block(&mut self.doc, Some(DirectiveTargetKind::YamlSequence));
            }
        };
        self.unread_trivia(leading);
        if section_start != 0 {
            self.record_sequence_section(&mut sections, section_start..items.len(), section_state);
            // A skip or table directive before the first row ends at the next
            // directive. Its effect is now represented by that row range.
            let initial = self.doc.state(state);
            if initial.preserve || initial.table_compact.is_some() {
                state = self.doc.states.intern(DirectiveState {
                    preserve: false,
                    table_compact: None,
                    ..initial.clone()
                });
            }
        }
        let id = self.ast.push_node(YamlAstNode::semantic(
            YamlAstKind::Sequence(YamlSequence {
                indent,
                items,
                tag: None,
                anchor: None,
                flow_collapse_hint: None,
            }),
            Span::new(start, end),
            node_leading,
            state,
        ));
        if !sections.is_empty() {
            self.doc.yaml_sequence_sections.insert(id.index(), sections);
        }
        Ok(id)
    }

    fn record_sequence_section(
        &self,
        sections: &mut Vec<YamlSequenceSection>,
        rows: std::ops::Range<usize>,
        state: StateId,
    ) {
        let state = self.doc.state(state);
        let style = if state.preserve {
            YamlSequenceStyle::Preserve
        } else if let Some(compact) = state.table_compact {
            YamlSequenceStyle::Table { compact }
        } else {
            return;
        };
        sections.push(YamlSequenceSection { rows, style });
    }

    fn parse_plain_scalar_line(
        &mut self,
        leading: Vec<YamlTrivia>,
        min_indent: usize,
        line_value: LineValue,
    ) -> Result<YamlNodeId> {
        let line = self.source.lines[self.line];
        if let Some(block) =
            quoted_scalar_block_from_value(self.source, self.line, self.end, line_value)
        {
            let id = self.parse_quoted_scalar_block(block)?;
            self.ast.node_mut(id).leading_trivia = leading.into();
            return Ok(id);
        }

        self.line += 1;
        let id = self.push_scalar_line_with_comment(
            line.full.into(),
            line_value.value,
            line_value.trailing_comment,
            match min_indent.checked_sub(1) {
                Some(parent_indent) => PlainScalarContinuation::Nested { parent_indent },
                None => PlainScalarContinuation::Root,
            },
        )?;
        self.ast.node_mut(id).leading_trivia = leading.into();
        Ok(id)
    }

    fn parse_flow_collapse_hint_collection(
        &mut self,
        parent_indent: usize,
        leading: Vec<YamlTrivia>,
        hint: FlowCollapseHint,
        container_is_target: bool,
    ) -> Result<YamlNodeId> {
        let opener_line = self.source.lines[self.line];
        let id = match hint.rest {
            FlowCollapseRest::Empty => {
                self.line += 1;
                let nested_leading = self.take_leading_trivia()?;
                let text = self.source.line_text(self.line);
                let indent = indentation(text);
                self.parse_block(indent, nested_leading, container_is_target)?
                    .expect("prechecked flow collapse hint has a block collection target")
            }
            FlowCollapseRest::InlineMapping { key_start, colon } => self.parse_mapping(
                key_start,
                BlockKey::Implicit { colon },
                MappingStart::Inline { parent_indent },
            )?,
        };
        self.mark_flow_collapse_hint(id, opener_line.full.start(), hint.opener);
        self.ast.node_mut(id).leading_trivia = leading.into();
        Ok(id)
    }

    fn mark_flow_collapse_hint(&mut self, id: YamlNodeId, source_start: usize, opener: Span) {
        let node = self.ast.node_mut(id);
        node.span.set_start(source_start);
        match &mut node.kind {
            YamlAstKind::Sequence(sequence) => {
                sequence.flow_collapse_hint = Some(SourceSpan::new(opener));
            }
            YamlAstKind::Mapping(mapping) => {
                mapping.flow_collapse_hint = Some(SourceSpan::new(opener));
            }
            _ => {}
        }
    }

    fn parse_entry_flow(
        &mut self,
        kind: EntryKind,
        start: usize,
        indent: usize,
    ) -> Result<Option<YamlNodeId>> {
        match flow_entry_at(self.source, self.line, self.end, start) {
            Some(FlowEntry::BracedKey) => {
                self.has_braced_sequence_key |= kind == EntryKind::SequenceItem;
                return Ok(None);
            }
            Some(FlowEntry::Collection(block)) => {
                self.parse_flow_collection_block(block, Vec::new())
            }
            Some(FlowEntry::Collapse(hint)) => {
                self.parse_flow_collapse_hint_collection(indent, Vec::new(), hint, false)
            }
            Some(FlowEntry::Unclosed) => self.parse_unclosed_flow(Vec::new()),
            None => return Ok(None),
        }
        .map(Some)
    }

    fn parse_unclosed_flow(&mut self, leading: Vec<YamlTrivia>) -> Result<YamlNodeId> {
        // A genuine unclosed collection has no known end. Keep its remaining
        // source together, including lines that resemble block entries.
        let span = Span::new(
            self.source.lines[self.line].full.start(),
            self.source.lines[self.end - 1].full.end(),
        );
        self.parse_opaque_flow_node(span, leading)
    }

    fn parse_tab_indented_opaque(&mut self, leading: Vec<YamlTrivia>) -> Result<YamlNodeId> {
        let line = self.source.lines[self.line];
        let block = tab_indented_block_at(self.source, self.line, self.end);
        let state = self
            .engine
            .state_for_yaml_node(&mut self.doc, DirectiveTargetKind::YamlUnsupported);
        let state_value = self.doc.state(state);
        if state_value.markdown_target
            || state_value.embedded_formatter.is_some()
            || state_value.table_compact.is_some()
        {
            return Err(yaml_error_at(
                self.source,
                line.text.start()
                    + tab_in_indentation(self.source.line_text(self.line)).unwrap_or(0),
                "tabs in YAML indentation are unsupported",
            ));
        }
        self.line = self.source.line_at_byte(block.end.saturating_sub(1)) + 1;
        Ok(self.ast.push_node(YamlAstNode::semantic(
            YamlAstKind::Opaque(YamlOpaque {
                reason: YamlOpaqueReason::UnsupportedLine,
            }),
            block,
            leading,
            state,
        )))
    }

    fn parse_bom_prefixed_opaque(&mut self, leading: Vec<YamlTrivia>) -> Result<YamlNodeId> {
        let line = self.source.lines[self.line];
        let end_line = (self.line + 1..self.end)
            .find(|line| {
                let text = self.source.line_text(*line);
                indentation(text) == 0 && document_marker_line_info(text).is_some()
            })
            .unwrap_or(self.end);
        let block = Span::new(
            line.full.start(),
            self.source.lines[end_line - 1].full.end(),
        );
        let state = self
            .engine
            .state_for_yaml_node(&mut self.doc, DirectiveTargetKind::YamlUnsupported);
        let state_value = self.doc.state(state);
        let scan = scan_yaml_lines(self.source, block);
        if state_value.markdown_target
            || state_value.embedded_formatter.is_some()
            || state_value.table_compact.is_some()
            || yaml_scan_has_active_fmt_directive(self.source, &scan)
        {
            return Err(yaml_error_at(
                self.source,
                line.text.start(),
                "formatting this BOM-prefixed YAML root is unsupported",
            ));
        }
        self.line = end_line;
        Ok(self.ast.push_node(YamlAstNode::semantic(
            YamlAstKind::Opaque(YamlOpaque {
                reason: YamlOpaqueReason::UnsupportedLine,
            }),
            block,
            leading,
            state,
        )))
    }

    fn parse_opaque_flow_node(
        &mut self,
        block: Span,
        leading: Vec<YamlTrivia>,
    ) -> Result<YamlNodeId> {
        let state = self
            .engine
            .state_for_yaml_node(&mut self.doc, DirectiveTargetKind::YamlUnsupported);
        let state_value = self.doc.state(state);
        if state_value.markdown_target
            || state_value.embedded_formatter.is_some()
            || state_value.table_compact.is_some()
        {
            let line = self.source.lines[self.line];
            return Err(yaml_error_at(
                self.source,
                line.text.start(),
                "fmt directive targets unsupported YAML flow syntax",
            ));
        }
        self.line = self.source.line_at_byte(block.end.saturating_sub(1)) + 1;
        Ok(self.ast.push_node(YamlAstNode::semantic(
            YamlAstKind::Opaque(YamlOpaque {
                reason: YamlOpaqueReason::UnsupportedFlow,
            }),
            block,
            leading,
            state,
        )))
    }

    fn parse_quoted_scalar_block(&mut self, block: QuotedScalarBlock) -> Result<YamlNodeId> {
        self.reject_same_line_yaml_directive(block.trailing_comment)?;
        let state = self
            .engine
            .state_for_yaml_node(&mut self.doc, DirectiveTargetKind::YamlScalar);
        self.validate_inline_scalar_directive_target(state, block.value)?;
        let metadata = scalar_metadata(self.source, block.value);
        let source = self.source.slice(metadata.content).trim_ascii();
        self.line = self.source.line_at_byte(block.full.end().saturating_sub(1)) + 1;
        Ok(self.push_scalar_value(
            YamlScalar {
                style: scalar_style(source),
                semantic: scalar_semantic_with_tag(
                    source,
                    metadata.tag.map(|tag| self.source.slice(tag)),
                ),
                value: SourceSpan::new(block.value),
                header: None,
                block_header: None,
                body: None,
                nested: None,
                tag: metadata.tag.map(SourceSpan::new),
                anchor: metadata.anchor.map(SourceSpan::new),
                trailing_comment: block.trailing_comment.map(SourceSpan::new),
            },
            block.full,
            state,
        ))
    }

    fn parse_flow_collection_block(
        &mut self,
        block: FlowCollectionBlock,
        leading: Vec<YamlTrivia>,
    ) -> Result<YamlNodeId> {
        self.reject_same_line_yaml_directive(block.trailing_comment)?;

        let target = flow_collection_directive_target(self.source, block.collection);
        let needs_rollback = self.engine.has_pending_target_directives();
        let engine_checkpoint = needs_rollback.then(|| self.engine.clone());
        let states_checkpoint = needs_rollback.then(|| self.doc.states.clone());
        let state = self.engine.state_for_yaml_node(&mut self.doc, target);
        let checkpoint = self.ast.nodes.len();
        let template_spans_possible = self.template_spans_possible_for_state(state);
        let delimiters = if template_spans_possible {
            self.doc.state(state).template_delimiters.as_slice()
        } else {
            &[]
        };
        let Some(id) = parse_flow_collection(self.source, &mut self.ast, state, delimiters, block)
        else {
            if let Some(engine) = engine_checkpoint {
                self.engine = engine;
            }
            if let Some(states) = states_checkpoint {
                self.doc.states = states;
            }
            return self.parse_opaque_flow_node(block.span, leading);
        };
        if let Err(err) = self.validate_flow_collection_directive_target(state, block.value) {
            self.ast.nodes.truncate(checkpoint);
            return Err(err);
        }
        // Properties on a line such as "--- &db:1" belong to the root,
        // but the marker and its properties are emitted as leading trivia.
        if let Some(marker) = last_document_marker(&leading)
            && let Some(anchor) = scalar_metadata(
                self.source,
                Span::new(marker.start + "---".len(), marker.end),
            )
            .anchor
            && name_has_punctuation(self.source.slice(anchor))
        {
            self.ast.node_mut(id).require_parent_entry_preservation();
        }
        self.ast.node_mut(id).leading_trivia = leading.into();
        self.line = self.source.line_at_byte(block.span.end.saturating_sub(1)) + 1;
        Ok(id)
    }

    fn parse_block_scalar(&mut self, block: BlockScalar) -> Result<YamlNodeId> {
        self.reject_same_line_yaml_directive(block.trailing_comment)?;
        let state = self
            .engine
            .state_for_yaml_node(&mut self.doc, DirectiveTargetKind::YamlScalar);
        let state_value = self.doc.state(state);
        let metadata = scalar_metadata(self.source, block.value);
        let style = block_scalar_style(self.source.slice(block.header));
        if state_value.embedded_formatter.is_some() && style != YamlScalarStyle::LiteralBlock {
            return Err(self.embedded_formatter_target_error(state, block.value));
        }
        self.line = self.source.line_at_byte(block.full.end().saturating_sub(1)) + 1;
        Ok(self.push_scalar_value(
            YamlScalar {
                style,
                semantic: YamlScalarSemantic::String,
                value: SourceSpan::new(block.value),
                header: Some(SourceSpan::new(block.header)),
                block_header: Some(block.header_info),
                body: Some(SourceSpan::new(block.body)),
                nested: None,
                tag: metadata.tag.map(SourceSpan::new),
                anchor: metadata.anchor.map(SourceSpan::new),
                trailing_comment: block.trailing_comment.map(SourceSpan::new),
            },
            block.full,
            state,
        ))
    }

    fn push_scalar_value(&mut self, scalar: YamlScalar, span: Span, state: StateId) -> YamlNodeId {
        let id = self.ast.push_node(YamlAstNode::semantic(
            YamlAstKind::Scalar(scalar),
            span,
            Vec::new(),
            state,
        ));
        self.record_markdown_target(id);
        id
    }

    fn record_markdown_target(&mut self, id: YamlNodeId) {
        let node = self.ast.node(id);
        let YamlAstKind::Scalar(scalar) = &node.kind else {
            return;
        };
        let state = self.doc.state(node.state);
        // A parent tag can select a scalar already selected by a directive.
        if !state.preserve
            && yaml_scalar_is_markdown_target(self.source, state, scalar)
            && self.markdown_targets.last() != Some(&id)
        {
            self.markdown_targets.push(id);
        }
    }

    // An inline value can become a block. Both spellings must put front
    // matter and fences in the same order in the verification tree.
    pub(super) fn parse_markdown_targets(&mut self) -> Result<()> {
        for &id in &self.markdown_targets {
            let node = self.ast.node_mut(id);
            let YamlAstKind::Scalar(scalar) = &mut node.kind else {
                unreachable!("scalar value")
            };
            let state = self.doc.state(node.state);
            let Some(nested_source) = markdown_scalar_source(self.source, scalar) else {
                continue;
            };
            let range = Span::new(0, nested_source.as_str().len());
            let options = state.markdown_options(self.options);
            let config = config_for_directive_state(self.config, state);
            let mut nested = if self.plan_emits {
                crate::core::markdown::parse_markdown(&nested_source, range, options, &config)?
            } else {
                crate::core::markdown::parse_markdown_for_concrete_validation(
                    &nested_source,
                    range,
                    options,
                    &config,
                )?
            };
            nested.source = Some(nested_source);
            scalar.nested = Some(compact_nested_document_index(self.doc.push_nested(nested)));
        }
        Ok(())
    }

    fn push_scalar_line_with_comment(
        &mut self,
        mut span: Span,
        mut value: Span,
        mut trailing_comment: Option<Span>,
        continuation: PlainScalarContinuation,
    ) -> Result<YamlNodeId> {
        let mut metadata = scalar_metadata(self.source, value);
        if !self.source.slice(metadata.content).trim_ascii().is_empty() {
            self.reject_same_line_yaml_directive(trailing_comment)?;
        }
        if scalar_content_flow_collection_target(self.source, metadata.content).is_some() {
            return self.parse_flow_collection_block(
                FlowCollectionBlock {
                    span,
                    value,
                    collection: metadata.content,
                    trailing_comment,
                },
                Vec::new(),
            );
        }
        let mut state = self
            .engine
            .state_for_yaml_node(&mut self.doc, DirectiveTargetKind::YamlScalar);
        self.validate_inline_scalar_directive_target(state, value)?;
        if metadata.content.is_empty() && (metadata.tag.is_some() || metadata.anchor.is_some()) {
            value = metadata.content;
        }
        let source = self.source.slice(metadata.content).trim_ascii();
        if alias_scalar(source) {
            self.validate_non_scalar_value_directive_target(state, metadata.content)?;
            return Ok(self.ast.push_node(YamlAstNode::semantic(
                YamlAstKind::Alias(YamlAlias {
                    value: SourceSpan::new(metadata.content),
                    trailing_comment: trailing_comment.map(SourceSpan::new),
                }),
                span,
                Vec::new(),
                state,
            )));
        }
        let style = scalar_style(source);
        // A literal hash after non-ASCII whitespace can look like a comment
        // in flow style. Preserve it without losing any continuation lines.
        if style == YamlScalarStyle::Plain
            && (trailing_comment.is_some() && super::syntax::plain_comment_is_ambiguous(source)
                || source
                    .match_indices('#')
                    .any(|(i, _)| super::syntax::comment_can_start(source, 0, i)))
        {
            if self.doc.state(state).markdown_target {
                return Err(yaml_error_at(
                    self.source,
                    value.start,
                    "fmt: markdown cannot target a plain scalar with an ambiguous trailing comment",
                ));
            }
            state = self.doc.states.intern(DirectiveState {
                preserve: true,
                ..self.doc.state(state).clone()
            });
        }
        if trailing_comment.is_none()
            && style == YamlScalarStyle::Plain
            && !source.is_empty()
            && plain_scalar_comment_start(source).is_none()
            && let Some(extension) = self.take_plain_scalar_continuation(continuation)
        {
            span.end = extension.span_end;
            value.end = extension.value_end;
            metadata.content.end = extension.value_end;
            trailing_comment = extension.trailing_comment;
            self.reject_same_line_yaml_directive(trailing_comment)?;
        }
        let source = self.source.slice(metadata.content).trim_ascii();
        Ok(self.push_scalar_value(
            YamlScalar {
                style,
                semantic: scalar_semantic_with_tag(
                    source,
                    metadata.tag.map(|tag| self.source.slice(tag)),
                ),
                value: SourceSpan::new(value),
                header: None,
                block_header: None,
                body: None,
                nested: None,
                tag: metadata.tag.map(SourceSpan::new),
                anchor: metadata.anchor.map(SourceSpan::new),
                trailing_comment: trailing_comment.map(SourceSpan::new),
            },
            span,
            state,
        ))
    }

    fn take_plain_scalar_continuation(
        &mut self,
        continuation: PlainScalarContinuation,
    ) -> Option<PlainScalarExtension> {
        if matches!(continuation, PlainScalarContinuation::None) {
            return None;
        }

        let initial_line = self.line;
        let mut scan = self.line;
        let mut final_line = self.line;
        let mut span_end = None;
        let mut value_end = None;
        let mut trailing_comment = None;

        while scan < self.end {
            let line = self.source.lines[scan];
            let text = self.source.line_text(scan);
            if text.trim_ascii().is_empty() {
                scan += 1;
                continue;
            }
            if !plain_scalar_continuation_line(text, continuation) {
                break;
            }

            final_line = scan + 1;
            span_end = Some(line.full.end());
            if let Some(comment_start) = plain_scalar_comment_start(text) {
                value_end = Some(line.text.start() + text[..comment_start].trim_ascii_end().len());
                trailing_comment = Some(Span::new(
                    line.text.start() + comment_start,
                    line.text.end(),
                ));
                break;
            }
            value_end = Some(line.text.end());
            scan += 1;
        }

        if final_line == initial_line {
            return None;
        }

        self.line = final_line;
        Some(PlainScalarExtension {
            span_end: span_end.expect("continuation has a final line"),
            value_end: value_end.expect("continuation has a final line"),
            trailing_comment,
        })
    }

    fn validate_inline_scalar_directive_target(&self, state: StateId, span: Span) -> Result<()> {
        let state_value = self.doc.state(state);
        if state_value.embedded_formatter.is_some() {
            return Err(self.embedded_formatter_target_error(state, span));
        }
        if state_value.markdown_target {
            return Ok(());
        }
        Ok(())
    }

    fn validate_flow_collection_directive_target(&self, state: StateId, span: Span) -> Result<()> {
        let state_value = self.doc.state(state);
        if state_value.embedded_formatter.is_some() {
            return Err(self.embedded_formatter_target_error(state, span));
        }
        if state_value.markdown_target {
            return Err(yaml_error_at(
                self.source,
                span.start,
                "fmt: markdown targets a scalar value",
            ));
        }
        Ok(())
    }

    fn validate_non_value_directive_target(&self, node: YamlNodeId) -> Result<()> {
        let state = self.ast.node(node).state;
        self.validate_non_scalar_value_directive_target(state, self.ast.node(node).span.span())
    }

    fn validate_non_scalar_value_directive_target(&self, state: StateId, span: Span) -> Result<()> {
        let state_value = self.doc.state(state);
        if state_value.embedded_formatter.is_some() {
            return Err(self.embedded_formatter_target_error(state, span));
        }
        if state_value.markdown_target {
            return Err(yaml_error_at(
                self.source,
                span.start,
                "fmt: markdown targets a scalar value",
            ));
        }
        Ok(())
    }

    fn embedded_formatter_target_error(&self, state: StateId, span: Span) -> YamarkError {
        let name = self
            .doc
            .state(state)
            .embedded_formatter
            .as_deref()
            .unwrap_or("embedded formatter");
        yaml_error_at(
            self.source,
            span.start,
            format!("fmt: {name} targets a literal block scalar"),
        )
    }
}
