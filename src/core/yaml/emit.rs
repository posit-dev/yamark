//! Emission of YAML documents, block mappings, and block sequences.

use super::block_scalar::{
    emit_yaml_alias, format_external_block_scalar, line_ending_or_default,
    render_yaml_block_scalar_value_header, yaml_scalar_keeps_parent_header,
};
use super::flow_emit::{emit_yaml_flow_collection, emit_yaml_flow_collection_block_into};
use super::inline::{Inline, yaml_block_collection_has_flow_collapse_hint};
use super::policy::CollectionProperties;
use super::scalar::{
    ScalarPosition, emit_plain_scalar_below_parent, emit_yaml_scalar, plain_item_stays_below_dash,
    plain_scalar_below,
};
use super::simple::strip_newline;
use super::syntax::{explicit_indicator_at, indentation, line_ending_for_span};
use super::table::emit_flow_table_sequence_into;
use super::{SequencePart, block_mapping_entry, sequence_parts};
use crate::core::document::{Document, FormatOptions};
use crate::core::source::{SourceBuffer, SourceSpan, Span};
use crate::core::yaml_model::{
    YamlAstKind, YamlAstNode, YamlDocumentAst, YamlEmitPlan, YamlMapping, YamlMappingPair,
    YamlNodeId, YamlRenderedKind, YamlSequence, YamlSequenceStyle, YamlTrivia, YamlTriviaKind,
};
use crate::diagnostic::Result;
use crate::plugins::PluginRegistry;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct YamlEmissionStats {
    pub emitted_nodes: usize,
}

#[derive(Default)]
pub(super) struct YamlWriter {
    pub(super) text: String,
    stats: YamlEmissionStats,
    // After an inline Markdown value becomes a block, adjacent blank lines
    // belong to its body even when the next entry owns their source spans.
    pub(super) markdown_body_end: Option<usize>,
}

impl YamlWriter {
    pub(super) fn emit_trivia(&mut self, source: &SourceBuffer, trivia: &[YamlTrivia]) {
        for item in trivia {
            if item.kind == YamlTriviaKind::Blank
                && self.markdown_body_end == Some(item.span.start())
            {
                self.text.push_str(line_ending_for_span(source, item.span));
                self.markdown_body_end = Some(item.span.end());
            } else {
                self.text.push_str(source.slice(item.span));
            }
        }
    }
}

pub(crate) fn emit_planned_yaml_document_with_stats(
    source: &SourceBuffer,
    document: &Document,
    options: FormatOptions,
    plugins: &PluginRegistry,
) -> Result<(String, YamlEmissionStats)> {
    let Some(ast) = document.yaml.as_ref() else {
        return Ok((
            source.slice(document.range).to_owned(),
            YamlEmissionStats::default(),
        ));
    };
    let mut writer = YamlWriter {
        text: String::with_capacity(ast.range.len()),
        ..Default::default()
    };
    let insert_document_markers = yaml_is_unmarked_flow_mapping_stream(source, ast);
    let context = YamlEmitContext {
        source,
        document,
        ast,
        options,
        plugins,
        compact_prefix: None,
    };
    // A document can span multiple roots. Only a marker between roots
    // separates their layouts. Repeated end markers can belong to earlier roots.
    for roots in ast.roots.chunk_by(|_, right| {
        !insert_document_markers
            && !right.node.is_some_and(|id| {
                ast.node(id).leading_trivia.iter().any(|trivia| {
                    trivia.kind == YamlTriviaKind::DocumentMarker
                        && indentation(source.slice(trivia.span)) == 0
                })
            })
    }) {
        if insert_document_markers {
            writer.text.push_str("---");
            writer.text.push_str(options.default_line_ending);
        }
        let start = writer.text.len();
        let mut preserve_source = false;
        let initial_stats = writer.stats;
        let initial_markdown_body_end = writer.markdown_body_end;
        for node in roots.iter().filter_map(|root| root.node) {
            preserve_source |= ast.node(node).preserve_document.is_some();
            emit_yaml_node(&mut writer, context, node)?;
        }
        if preserve_source {
            // Finish every sibling first so embedded formatter errors surface.
            // Retain the entire document to keep its indentation consistent.
            writer.text.truncate(start);
            writer.stats = initial_stats;
            writer.markdown_body_end = initial_markdown_body_end;
            for node in roots.iter().filter_map(|root| root.node) {
                let root = ast.node(node);
                writer.emit_trivia(source, &root.leading_trivia);
                // Empty document spans are already part of the surrounding trivia.
                if !matches!(root.kind, YamlAstKind::Empty) {
                    writer.text.push_str(source.slice(root.span));
                }
                writer.stats.emitted_nodes += 1;
            }
        }
    }
    writer.emit_trivia(source, &ast.trailing_trivia);
    restore_yaml_bom(source, document, &mut writer.text);
    Ok((writer.text, writer.stats))
}

fn yaml_is_unmarked_flow_mapping_stream(source: &SourceBuffer, ast: &YamlDocumentAst) -> bool {
    // Use the AST produced by the normal parse rather than scanning the source
    // again. Multiple one-line flow mappings need document markers, while the
    // mapping shape excludes valid YAML multiline scalars. The line count also
    // excludes multiline roots and intervening trivia.
    ast.roots.len() >= 2
        && ast.roots.len() == source.lines.len()
        && ast.roots.iter().all(|root| {
            root.start_marker.is_none()
                && root.end_marker.is_none()
                && root
                    .node
                    .is_some_and(|node| matches!(&ast.node(node).kind, YamlAstKind::FlowMapping(_)))
        })
}

fn restore_yaml_bom(source: &SourceBuffer, document: &Document, out: &mut String) {
    let Some(bom) = source.bom else {
        return;
    };
    if document.range.start != bom.start || out.starts_with('\u{feff}') {
        return;
    }
    let placeholder = " ".repeat(bom.len());
    if out.starts_with(&placeholder) {
        out.replace_range(0..placeholder.len(), "\u{feff}");
    } else {
        out.insert(0, '\u{feff}');
    }
}

#[derive(Clone, Copy)]
pub(super) struct YamlEmitContext<'a> {
    pub(super) source: &'a SourceBuffer,
    pub(super) document: &'a Document,
    pub(super) ast: &'a YamlDocumentAst,
    pub(super) options: FormatOptions,
    pub(super) plugins: &'a PluginRegistry,
    compact_prefix: Option<CompactSequencePrefix>,
}

#[derive(Clone, Copy)]
struct CompactSequencePrefix {
    line: SourceSpan,
    output_start: usize,
}

impl YamlEmitContext<'_> {
    pub(super) fn with_options(self, options: FormatOptions) -> Self {
        Self { options, ..self }
    }

    fn emit_source(self, out: &mut String, span: impl Into<Span>) {
        let mut span = span.into();
        if let Some(prefix) = self.compact_prefix
            && prefix.line.start() <= span.start
            && span.start < prefix.line.end()
        {
            // A compact child can retain the same physical header as its
            // ancestors. Replace their emitted markers with that header once.
            out.truncate(prefix.output_start);
            span.start = prefix.line.start();
        }
        out.push_str(self.source.slice(span));
    }
}

fn emit_yaml_node(
    writer: &mut YamlWriter,
    context: YamlEmitContext<'_>,
    id: YamlNodeId,
) -> Result<()> {
    writer.stats.emitted_nodes += 1;
    let YamlEmitContext {
        source,
        document,
        ast,
        options,
        ..
    } = context;
    let node = ast.node(id);
    if matches!(
        node.emit,
        YamlEmitPlan::Rendered(YamlRenderedKind::BlockFlowCollection)
    ) && let Some(marker) = node.inline_document_marker(source)
    {
        // A block mapping or sequence cannot start on the marker's line.
        writer.emit_trivia(
            source,
            &node.leading_trivia[..node.leading_trivia.len() - 1],
        );
        writer.text.push_str(source.slice(marker).trim_ascii_end());
        writer
            .text
            .push_str(line_ending_or_default(source, node.span, options));
    } else {
        writer.emit_trivia(source, &node.leading_trivia);
    }
    let out = &mut writer.text;
    if matches!(node.emit, YamlEmitPlan::PreserveSource) {
        context.emit_source(out, node.span);
        return Ok(());
    }
    let state = document.state(node.state);
    let options = state.yaml_options(options);
    if matches!(
        node.emit,
        YamlEmitPlan::Rendered(YamlRenderedKind::CompactCollection)
    ) {
        Inline::Compact
            .emit(out, source, document, ast, id)
            .expect("planned compact YAML collection should render during emission");
        out.push_str(line_ending_for_span(source, node.span));
        return Ok(());
    }
    let context = context.with_options(options);

    match &node.kind {
        YamlAstKind::Empty => {}
        YamlAstKind::Opaque(_) => context.emit_source(out, node.span),
        YamlAstKind::Scalar(scalar) => {
            emit_yaml_scalar(writer, context, scalar, node, ScalarPosition::Root)?;
        }
        YamlAstKind::Alias(alias) => {
            emit_yaml_alias(out, source, alias, node);
        }
        YamlAstKind::FlowSequence(_) | YamlAstKind::FlowMapping(_) => {
            emit_yaml_flow_collection(out, context, id);
        }
        YamlAstKind::Mapping(mapping) => {
            emit_yaml_mapping(writer, context, node, mapping, None)?;
        }
        YamlAstKind::Sequence(sequence) => {
            emit_yaml_sequence(writer, context, id, sequence)?;
        }
    }
    Ok(())
}

fn emit_yaml_sequence(
    writer: &mut YamlWriter,
    context: YamlEmitContext<'_>,
    id: YamlNodeId,
    sequence: &YamlSequence,
) -> Result<()> {
    let YamlEmitContext {
        source,
        document,
        ast,
        ..
    } = context;
    let node = ast.node(id);
    let indent = node.block_indent();
    if let Some(compact) = document.state(node.state).table_compact {
        emit_flow_table_sequence_into(writer, context, node, &sequence.items, compact)
            .expect("planned YAML table");
        return Ok(());
    }
    for part in sequence_parts(document, id, sequence.items.len()) {
        let index = match part {
            SequencePart::Row(index) => index,
            SequencePart::Section(section) => {
                let rows = &sequence.items[section.rows.clone()];
                if let YamlSequenceStyle::Table { compact } = section.style
                    && emit_flow_table_sequence_into(writer, context, node, rows, compact).is_some()
                {
                    continue;
                }
                let item = &rows[0];
                if section.rows.start != 0 || item.leading_trivia != node.leading_trivia {
                    writer.emit_trivia(source, &item.leading_trivia);
                }
                let last = &sequence.items[section.rows.end - 1];
                let end = last
                    .value
                    .map_or(last.line.end(), |value| ast.node(value).span.end());
                context.emit_source(&mut writer.text, Span::new(item.line.start(), end));
                continue;
            }
        };
        let item = &sequence.items[index];
        if index != 0 || item.leading_trivia != node.leading_trivia {
            writer.emit_trivia(source, &item.leading_trivia);
        }
        let Some(value) = item.value else {
            context.emit_source(&mut writer.text, item.line);
            continue;
        };
        let value_node = ast.node(value);
        let context =
            if item.value_on_marker_line && matches!(value_node.kind, YamlAstKind::Sequence(_)) {
                YamlEmitContext {
                    compact_prefix: Some(
                        context
                            .compact_prefix
                            .filter(|prefix| prefix.line == item.line)
                            .unwrap_or(CompactSequencePrefix {
                                line: item.line,
                                output_start: writer.text.len(),
                            }),
                    ),
                    ..context
                }
            } else {
                context
            };
        if item.value_on_marker_line
            && let YamlAstKind::Mapping(mapping) = &value_node.kind
            && matches!(value_node.emit, YamlEmitPlan::None)
        {
            emit_yaml_mapping(writer, context, value_node, mapping, Some(indent))?;
            continue;
        }
        BlockEntry {
            marker: Marker::Dash(indent),
            line: item.line,
            span: Span::new(item.line.start(), value_node.span.end()),
            comment: item.trailing_comment,
            value,
        }
        .emit(writer, context)?;
    }
    Ok(())
}

// An authored entry owns the complete source span, including any compact
// ancestors on the same line. Decide whether to replay it before emitting
// the marker or invoking a child formatter.
struct BlockEntry<'a> {
    marker: Marker<'a>,
    line: SourceSpan,
    span: Span,
    comment: Option<SourceSpan>,
    value: YamlNodeId,
}

enum Marker<'a> {
    Dash(usize),
    Key {
        column: usize,
        dash: Option<usize>,
        pair: &'a YamlMappingPair,
        explicit_line: Option<usize>,
    },
}

fn emit_yaml_mapping(
    writer: &mut YamlWriter,
    context: YamlEmitContext<'_>,
    node: &YamlAstNode,
    mapping: &YamlMapping,
    first_dash: Option<usize>,
) -> Result<()> {
    let mut dash = first_dash;
    for (index, pair) in mapping.pairs.iter().enumerate() {
        let dash = dash.take();
        if index != 0 || pair.leading_trivia != node.leading_trivia {
            writer.emit_trivia(context.source, &pair.leading_trivia);
        }
        let Some(entry) = block_mapping_entry(context.source, context.document, context.ast, pair)
        else {
            context.emit_source(&mut writer.text, pair.source);
            continue;
        };
        BlockEntry {
            marker: Marker::Key {
                column: node.block_indent(),
                dash,
                pair,
                explicit_line: entry.explicit_line,
            },
            line: pair.line,
            span: pair.source.span(),
            comment: pair.trailing_comment,
            value: entry.value,
        }
        .emit(writer, context)?;
    }
    Ok(())
}

impl BlockEntry<'_> {
    fn emit(&self, writer: &mut YamlWriter, mut context: YamlEmitContext<'_>) -> Result<()> {
        let YamlEmitContext {
            source,
            ast,
            options,
            ..
        } = context;
        let out = &mut writer.text;
        let node = ast.node(self.value);
        if node.requires_parent_header_preservation() {
            if matches!(node.emit, YamlEmitPlan::PreserveSource) {
                context.emit_source(out, self.span);
                return Ok(());
            }
            // A compact child's first entry replays the shared marker line.
            let end = if node.span.start() < self.line.end() {
                self.line.start()
            } else {
                self.line.end()
            };
            context.emit_source(out, Span::new(self.span.start, end));
            return emit_yaml_node(writer, context, self.value);
        }
        if matches!(node.kind, YamlAstKind::Opaque(_))
            || matches!(node.emit, YamlEmitPlan::PreserveSource)
                && (!matches!(
                    node.kind,
                    YamlAstKind::Sequence(_) | YamlAstKind::Mapping(_)
                ) || yaml_block_collection_has_flow_collapse_hint(node))
        {
            context.emit_source(out, self.span);
            return Ok(());
        }

        if let YamlAstKind::Scalar(scalar) = &node.kind {
            let formatted = if matches!(node.emit, YamlEmitPlan::ExternalBlockScalar) {
                let Some(block) = format_external_block_scalar(context, scalar, node)? else {
                    context.emit_source(out, self.span);
                    return Ok(());
                };
                Some(block)
            } else {
                None
            };
            if yaml_scalar_keeps_parent_header(source, node, self.line, self.comment) {
                // Properties on the retained parent line must not be repeated
                // on the child. Only the body is still editable.
                context.emit_source(out, Span::new(self.span.start, scalar.value.start()));
                let mut child = scalar.clone();
                child.tag = child.tag.filter(|tag| tag.start() >= child.value.start());
                child.anchor = child
                    .anchor
                    .filter(|anchor| anchor.start() >= child.value.start());
                let line = source.line_at_byte(child.value.start());
                let base_indent = child
                    .block_header
                    .filter(|header| header.indent.is_some())
                    .map(|header| header.base_indent)
                    .unwrap_or_else(|| indentation(source.line_text(line)));
                writer.stats.emitted_nodes += 1;
                if let Some(formatted) = formatted {
                    formatted.emit(out, &render_yaml_block_scalar_value_header(source, &child));
                } else {
                    emit_yaml_scalar(
                        writer,
                        context,
                        &child,
                        node,
                        ScalarPosition::AfterMarker(base_indent + options.indent_width),
                    )?;
                }
                return Ok(());
            }
            if let Some(formatted) = formatted {
                self.write_marker(out, &mut context);
                out.push(' ');
                formatted.emit(out, &render_yaml_block_scalar_value_header(source, scalar));
                return Ok(());
            }
        }

        self.write_marker(out, &mut context);
        self.write_value(writer, context)
    }

    fn write_marker(&self, out: &mut String, context: &mut YamlEmitContext<'_>) {
        match self.marker {
            Marker::Dash(indent) => {
                emit_spaces(out, indent);
                out.push('-');
            }
            Marker::Key {
                column,
                dash,
                pair,
                explicit_line,
            } => {
                if let Some(dash) = dash {
                    emit_spaces(out, dash);
                    out.push('-');
                    emit_spaces(out, column - dash - 1);
                } else {
                    emit_spaces(out, column);
                }
                let source = context.source;
                if let Some(line) = explicit_line {
                    let (body, newline) = strip_newline(source.slice(source.lines[line].full));
                    let body = explicit_mapping_key_body(source, pair, line).unwrap_or(body);
                    out.push_str(body.trim_ascii_end());
                    out.push_str(if newline.is_empty() {
                        line_ending_or_default(source, pair.line, context.options)
                    } else {
                        newline
                    });
                    // Replaying the first item in ": - # comment" also replays the colon.
                    context.compact_prefix = Some(CompactSequencePrefix {
                        line: pair.line,
                        output_start: out.len(),
                    });
                    emit_spaces(out, column);
                } else {
                    out.push_str(pair.block_key(source, context.ast));
                }
                out.push(':');
            }
        }
    }

    fn write_value(&self, writer: &mut YamlWriter, context: YamlEmitContext<'_>) -> Result<()> {
        let YamlEmitContext {
            source,
            document,
            ast,
            options,
            ..
        } = context;
        let out = &mut writer.text;
        let value = self.value;
        let node = ast.node(value);
        let dash = matches!(self.marker, Marker::Dash(_));
        match &node.kind {
            YamlAstKind::Mapping(_) | YamlAstKind::Sequence(_) => {
                if matches!(
                    node.emit,
                    YamlEmitPlan::Rendered(YamlRenderedKind::CompactCollection)
                ) {
                    out.push(' ');
                    Inline::Compact
                        .emit(out, source, document, ast, value)
                        .expect("planned compact YAML collection should render during emission");
                    out.push_str(line_ending_for_span(
                        source,
                        if dash { node.span } else { self.line },
                    ));
                } else {
                    emit_yaml_node_properties(out, source, node);
                    emit_inline_comment(out, source, self.comment);
                    out.push_str(line_ending_for_span(source, self.line));
                    emit_yaml_node(writer, context, value)?;
                }
            }
            YamlAstKind::FlowSequence(_) | YamlAstKind::FlowMapping(_)
                if matches!(
                    node.emit,
                    YamlEmitPlan::Rendered(YamlRenderedKind::BlockFlowCollection)
                ) =>
            {
                let newline = line_ending_or_default(source, self.line, options);
                let prefix = if dash && matches!(node.kind, YamlAstKind::FlowMapping(_)) {
                    Some(" ")
                } else {
                    out.push_str(newline);
                    None
                };
                emit_yaml_flow_collection_block_into(out, context, value, newline, prefix);
            }
            YamlAstKind::Scalar(scalar) if scalar.header.is_none() && scalar.value.is_empty() => {
                if matches!(node.emit, YamlEmitPlan::Rendered(_)) {
                    if self.comment.is_some() {
                        // A same-line directive cannot follow a populated value.
                        emit_inline_comment(out, source, self.comment);
                        out.push_str(line_ending_or_default(source, self.line, options));
                        emit_spaces(out, node.block_indent());
                    } else {
                        out.push(' ');
                    }
                    emit_yaml_scalar(
                        writer,
                        context,
                        scalar,
                        node,
                        ScalarPosition::AfterMarker(node.block_indent()),
                    )?;
                } else {
                    emit_inline_comment(out, source, self.comment.or(scalar.trailing_comment));
                    out.push_str(line_ending_for_span(source, self.line));
                }
            }
            YamlAstKind::Scalar(scalar) => {
                let indent = node.block_indent();
                writer.stats.emitted_nodes += 1;
                if plain_scalar_below(node, self.line)
                    && (!dash || plain_item_stays_below_dash(source, scalar, node))
                {
                    emit_plain_scalar_below_parent(out, source, scalar, node, self.line, indent);
                } else {
                    out.push(' ');
                    emit_yaml_scalar(
                        writer,
                        context,
                        scalar,
                        node,
                        ScalarPosition::AfterMarker(indent),
                    )?;
                }
            }
            _ => {
                out.push(' ');
                emit_yaml_node(writer, context, value)?;
            }
        }
        Ok(())
    }
}

fn explicit_mapping_key_body<'a>(
    source: &'a SourceBuffer,
    pair: &YamlMappingPair,
    key_line_index: usize,
) -> Option<&'a str> {
    let text = source.line_text(key_line_index);
    let key_start = pair
        .key
        .start()
        .checked_sub(source.lines[key_line_index].text.start())?;
    let marker = text[..key_start].rfind('?')?;
    explicit_indicator_at(text, marker, b'?')?;
    text[marker + 1..key_start]
        .chars()
        .all(char::is_whitespace)
        .then_some(&text[marker..])
}

pub(super) fn emit_spaces(out: &mut String, count: usize) {
    const SPACES: &str = "                                ";
    let mut remaining = count;
    while remaining >= SPACES.len() {
        out.push_str(SPACES);
        remaining -= SPACES.len();
    }
    out.push_str(&SPACES[..remaining]);
}

fn emit_yaml_node_properties(out: &mut String, source: &SourceBuffer, node: &YamlAstNode) {
    let CollectionProperties { tag, anchor } = CollectionProperties::for_node(source, node);
    let mut properties = [tag, anchor];
    properties.sort_unstable_by_key(|span| span.map(SourceSpan::start));
    for property in properties.into_iter().flatten() {
        out.push(' ');
        out.push_str(source.slice(property));
    }
}

pub(super) fn emit_inline_comment(
    out: &mut String,
    source: &SourceBuffer,
    comment: Option<SourceSpan>,
) {
    if let Some(comment) = comment {
        out.push(' ');
        out.push_str(source.slice(comment).trim_ascii_end());
    }
}
