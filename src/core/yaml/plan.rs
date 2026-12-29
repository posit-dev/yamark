//! YAML emission plans and contextual indentation.
//!
//! Planning borrows the completed arena after directives and parent properties
//! have settled. Validation can build the same tree without choosing a layout.

use super::block_scalar::{
    block_scalar_body_reindent_is_safe, block_scalar_following_comment_indent,
    inline_markdown_scalar_is_renderable, markdown_block_scalar_body_is_empty,
    resolve_inline_markdown_plan, yaml_scalar_keeps_parent_header,
};
use super::inline::{
    Inline, InlineOutput, compact_root_collection_allowed,
    yaml_block_collection_has_flow_collapse_hint, yaml_node_is_block_collection,
};
use super::policy::{
    CollectionProperties, YamlTemplatePresence, flow_mapping_keeps_layout, flow_trailing_comment,
    source_policy_requires_preservation, yaml_scalar_is_markdown_target,
};
use super::syntax::indentation;
use super::table::flow_table_sequence_renderable;
use super::{SequencePart, block_mapping_entry, sequence_parts};
use crate::config::Config;
use crate::core::directives::DirectiveDelta;
use crate::core::document::{Document, DocumentTrace, FormatOptions};
use crate::core::source::SourceBuffer;
use crate::core::yaml_model::{
    YamlAstKind, YamlAstNode, YamlDocumentAst, YamlDocumentRetention, YamlEmitPlan, YamlNodeId,
    YamlRenderedKind, YamlScalar, YamlSequenceStyle,
};

#[derive(Clone, Copy)]
pub(super) enum YamlPlanRefresh {
    Initial,
    Layout,
    Preservation,
}

impl YamlPlanRefresh {
    pub(super) fn for_delta(delta: &DirectiveDelta) -> Self {
        // Keep this exhaustive: a new directive field must be classified against
        // source_policy_requires_preservation. Layout-only
        // changes still invalidate widths and recompute every emission plan.
        let DirectiveDelta {
            preserve,
            markdown_target,
            yaml_compact: _,
            markdown_wrap: _,
            markdown_table_widths: _,
            markdown_canonical: _,
            markdown_format_footnotes: _,
            table_compact: _,
            add_template_delimiters,
            embedded_formatter,
            abbreviations: _,
        } = delta;
        if preserve.is_some()
            || markdown_target.is_some()
            || !add_template_delimiters.is_empty()
            || embedded_formatter.is_some()
        {
            Self::Preservation
        } else {
            // Nested replanning may also receive different base options. Even
            // an empty delta therefore refreshes layout.
            Self::Layout
        }
    }
}

/// A mapping starting on a dash aligns its keys with the first key.
/// Sequences nested in such a mapping can share the keys' column.
#[derive(Clone, Copy)]
enum BlockPosition {
    Line(usize),
    AfterDash(usize),
}

impl BlockPosition {
    fn column(self) -> usize {
        match self {
            Self::Line(column) | Self::AfterDash(column) => column,
        }
    }

    fn anchored(self, node: &YamlAstNode) -> Self {
        if !node.requires_source_indent {
            return self;
        }
        match &node.kind {
            YamlAstKind::Mapping(mapping) => match self {
                Self::Line(_) => Self::Line(mapping.indent),
                Self::AfterDash(_) => Self::AfterDash(mapping.indent),
            },
            YamlAstKind::Sequence(sequence) => Self::Line(sequence.indent),
            _ => self,
        }
    }

    fn mapping_value(self, child: &YamlAstNode, width: usize) -> Self {
        if let Self::AfterDash(column) = self
            && matches!(
                child.kind,
                YamlAstKind::Sequence(_) | YamlAstKind::FlowSequence(_)
            )
        {
            return Self::Line(column);
        }
        Self::Line(self.column() + width)
    }

    fn sequence_item(self, child: &YamlAstNode, on_marker_line: bool, width: usize) -> Self {
        if matches!(child.kind, YamlAstKind::FlowMapping(_))
            || on_marker_line && matches!(child.kind, YamlAstKind::Mapping(_))
        {
            Self::AfterDash(self.column() + 2)
        } else {
            Self::Line(self.column() + width)
        }
    }
}

struct YamlPlanner<'a> {
    source: &'a SourceBuffer,
    options: FormatOptions,
    config: &'a Config,
    doc: &'a Document,
    ast: &'a mut YamlDocumentAst,
    template_presence: &'a YamlTemplatePresence,
    may_need_markdown_finalization: bool,
    margins_changed: bool,
    expansion_failed: bool,
}

pub(super) fn plan_yaml_emits(
    source: &SourceBuffer,
    options: FormatOptions,
    config: &Config,
    doc: &mut Document,
    ast: &mut YamlDocumentAst,
    template_presence: &YamlTemplatePresence,
    refresh: YamlPlanRefresh,
) {
    let mut planner = YamlPlanner {
        source,
        options,
        config,
        doc,
        ast,
        template_presence,
        may_need_markdown_finalization: false,
        margins_changed: false,
        expansion_failed: false,
    };
    planner.plan(refresh);
    doc.yaml_may_need_markdown_finalization |= planner.may_need_markdown_finalization;
}

pub(super) fn record_plan_trace(trace: &mut DocumentTrace, ast: &YamlDocumentAst) {
    let mut rendered_scalars = 0usize;
    let mut rendered_flow = 0usize;
    let mut rendered_block_flow = 0usize;
    for node in &ast.nodes {
        match &node.emit {
            YamlEmitPlan::Rendered(
                YamlRenderedKind::EmptyMarkdownScalar
                | YamlRenderedKind::InlineMarkdownScalar
                | YamlRenderedKind::Scalar,
            ) => rendered_scalars += 1,
            YamlEmitPlan::Rendered(
                YamlRenderedKind::CompactCollection | YamlRenderedKind::FlowCollection,
            ) => rendered_flow += 1,
            YamlEmitPlan::Rendered(YamlRenderedKind::BlockFlowCollection) => {
                rendered_block_flow += 1;
            }
            _ => {}
        }
    }
    trace.planned_rendered_scalars = rendered_scalars;
    trace.planned_rendered_flow_collections = rendered_flow;
    trace.planned_rendered_block_flow_collections = rendered_block_flow;
}

impl YamlPlanner<'_> {
    fn plan(&mut self, refresh: YamlPlanRefresh) {
        match refresh {
            YamlPlanRefresh::Initial => {}
            YamlPlanRefresh::Layout => {
                for node in &self.ast.nodes {
                    node.invalidate_layout_caches();
                }
            }
            YamlPlanRefresh::Preservation => {
                for node in &mut self.ast.nodes {
                    node.invalidate_policy_caches();
                }
            }
        }
        // All children precede their parents. Decide which values can
        // move before placing any of them at an output column.
        for index in 0..self.ast.nodes.len() {
            self.prepare_node(YamlNodeId::new(index));
        }
        loop {
            for index in 0..self.ast.roots.len() {
                if let Some(root) = self.ast.roots[index].node {
                    self.place_root(root);
                }
            }
            if !self.margins_changed {
                break;
            }
            // A retained entry includes the parent's indentation. Propagate
            // that margin through its ancestors before placing siblings
            // again. Each repeat pins at least one more entry. A fresh
            // layout starts without these column-dependent decisions.
            self.margins_changed = false;
            for index in 0..self.ast.nodes.len() {
                if !matches!(self.ast.nodes[index].emit, YamlEmitPlan::PreserveSource) {
                    self.prepare_node(YamlNodeId::new(index));
                }
            }
        }
    }

    fn retain_entry(&mut self, id: YamlNodeId) {
        let node = self.ast.node_mut(id);
        self.margins_changed |= !node.requires_source_indent;
        node.requires_source_indent = true;
        node.emit = YamlEmitPlan::PreserveSource;
    }

    fn place_root(&mut self, root: YamlNodeId) {
        let node = self.ast.node(root);
        let column = match &node.kind {
            YamlAstKind::Mapping(mapping) => mapping.indent,
            YamlAstKind::Sequence(sequence) => sequence.indent,
            _ => yaml_node_source_indent(self.source, node),
        };
        let inline = compact_root_collection_allowed(self.ast, root).then(|| {
            node.inline_document_marker(self.source)
                .map_or(column, |marker| marker.len())
        });
        self.expansion_failed = false;
        self.place(root, BlockPosition::Line(column), inline);
        let root = self.ast.node_mut(root);
        if root.preserve_document != Some(YamlDocumentRetention::Syntax) {
            root.preserve_document = self
                .expansion_failed
                .then_some(YamlDocumentRetention::Layout);
        }
    }

    fn prepare_node(&mut self, id: YamlNodeId) {
        let node = self.ast.node(id);
        if node.must_preserve_source.is_none() {
            let keep = source_policy_requires_preservation(
                self.source,
                self.doc,
                node,
                self.template_presence
                    .spans_possible_for_state(self.doc, self.config, node.state),
            );
            self.ast.node_mut(id).must_preserve_source = Some(keep);
        }
        let plan = self.initial_plan(id);
        self.may_need_markdown_finalization |= matches!(
            plan,
            YamlEmitPlan::Rendered(YamlRenderedKind::InlineMarkdownScalar)
                | YamlEmitPlan::NestedMarkdownBlockScalar { .. }
        );
        // An external formatter can decline at write time. It keeps the
        // original block margin whether it formats the body or skips it.
        let requires_source_indent = matches!(
            plan,
            YamlEmitPlan::PreserveSource | YamlEmitPlan::ExternalBlockScalar
        ) || self.requires_source_indent(id);
        let node = self.ast.node_mut(id);
        node.emit = plan;
        node.requires_source_indent = requires_source_indent;
        if matches!(
            node.emit,
            YamlEmitPlan::Rendered(YamlRenderedKind::InlineMarkdownScalar)
        ) {
            let state = self.doc.state(node.state);
            let options = state.markdown_options(state.yaml_options(self.options));
            resolve_inline_markdown_plan(self.source, node, options);
        }
    }

    // A verbatim child pins the margin of its entire block collection.
    // Moving just its siblings could turn them into children or end the block.
    fn requires_source_indent(&self, id: YamlNodeId) -> bool {
        let pinned = |value: Option<YamlNodeId>, line, comment| {
            value.is_none_or(|value| {
                let node = self.ast.node(value);
                node.requires_source_indent
                    || yaml_scalar_keeps_parent_header(self.source, node, line, comment)
            })
        };
        match &self.ast.node(id).kind {
            YamlAstKind::Mapping(mapping) => mapping.pairs.iter().any(|pair| {
                pair.key_requires_source(self.ast)
                    || pair
                        .key_node
                        .is_some_and(|key| self.ast.node(key).requires_source_indent)
                    || pinned(
                        block_mapping_entry(self.source, self.doc, self.ast, pair)
                            .map(|entry| entry.value),
                        pair.line,
                        pair.trailing_comment,
                    )
            }),
            YamlAstKind::Sequence(sequence) => sequence_parts(self.doc, id, sequence.items.len())
                .any(|part| match part {
                    SequencePart::Row(index) => {
                        let item = &sequence.items[index];
                        pinned(item.value, item.line, item.trailing_comment)
                    }
                    SequencePart::Section(section) => match section.style {
                        YamlSequenceStyle::Preserve => true,
                        YamlSequenceStyle::Table { compact } => flow_table_sequence_renderable(
                            self.source,
                            self.doc,
                            self.ast,
                            &sequence.items[section.rows.clone()],
                            compact,
                        )
                        .is_none(),
                    },
                }),
            YamlAstKind::Opaque(_) => true,
            YamlAstKind::Scalar(scalar) => {
                block_scalar_following_comment_indent(self.source, scalar).is_some()
            }
            YamlAstKind::Empty
            | YamlAstKind::Alias(_)
            | YamlAstKind::FlowSequence(_)
            | YamlAstKind::FlowMapping(_) => false,
        }
    }

    fn initial_plan(&self, id: YamlNodeId) -> YamlEmitPlan {
        let node = self.ast.node(id);
        if node.must_preserve_source() {
            return YamlEmitPlan::PreserveSource;
        }
        let state = self.doc.state(node.state);
        let options = state.yaml_options(self.options);
        match &node.kind {
            YamlAstKind::Scalar(scalar) => self.yaml_scalar_emit_plan(node, scalar, options),
            YamlAstKind::Sequence(sequence) => {
                let Some(compact) = state.table_compact else {
                    return YamlEmitPlan::None;
                };
                if flow_table_sequence_renderable(
                    self.source,
                    self.doc,
                    self.ast,
                    &sequence.items,
                    compact,
                )
                .is_some()
                {
                    YamlEmitPlan::rendered_shape(YamlRenderedKind::Table)
                } else {
                    YamlEmitPlan::PreserveSource
                }
            }
            YamlAstKind::FlowSequence(_) | YamlAstKind::FlowMapping(_) => {
                if state.table_compact.is_some() {
                    return YamlEmitPlan::PreserveSource;
                }
                let multiline = yaml_flow_collection_has_source_newline(self.source, node);
                if multiline && !options.yaml_compact && !self.can_expand(id) {
                    return YamlEmitPlan::PreserveSource;
                }
                if Inline::Block
                    .width(self.source, self.doc, self.ast, id)
                    .is_some()
                {
                    YamlEmitPlan::rendered_shape(YamlRenderedKind::FlowCollection)
                } else {
                    // Only the complete entry owns properties attached on
                    // a parent line. The bracketed value alone can lose them.
                    YamlEmitPlan::PreserveSource
                }
            }
            _ => YamlEmitPlan::None,
        }
    }

    // Position each child at its actual output column. A parent comment
    // closes the inline position but does not prevent moving a nested block.
    fn place(&mut self, id: YamlNodeId, block: BlockPosition, inline: Option<usize>) {
        let block = block.anchored(self.ast.node(id));
        let column = block.column();
        self.ast.node_mut(id).set_block_indent(column);
        let node = self.ast.node(id);
        let options = self.doc.state(node.state).yaml_options(self.options);
        match &node.emit {
            YamlEmitPlan::PreserveSource | YamlEmitPlan::Rendered(YamlRenderedKind::Table) => {
                return;
            }
            YamlEmitPlan::Rendered(YamlRenderedKind::FlowCollection) => {
                if let Some(start) = inline
                    && let Some(width) = Inline::Block.width(self.source, self.doc, self.ast, id)
                    && (start + width > options.line_width
                        || !options.yaml_compact
                            && yaml_flow_collection_has_source_newline(self.source, node))
                    && self.can_expand(id)
                    && self.expand(id, block).is_none()
                {
                    // An over-width nested collection has no supported block spelling.
                    // Finish planning siblings so embedded diagnostics still run.
                    self.expansion_failed = true;
                }
                return;
            }
            YamlEmitPlan::Rendered(YamlRenderedKind::Scalar) => {
                if let YamlAstKind::Scalar(scalar) = &node.kind
                    && !block_scalar_body_reindent_is_safe(self.source, scalar, column, options)
                {
                    self.retain_entry(id);
                }
                return;
            }
            _ => {}
        }
        if !yaml_node_is_block_collection(self.ast, id) {
            return;
        }
        let hint = yaml_block_collection_has_flow_collapse_hint(node);
        // Braces do not shorten a single pair already on the dash's line.
        let single_pair = matches!(block, BlockPosition::AfterDash(_))
            && matches!(&node.kind, YamlAstKind::Mapping(mapping)
                if mapping.pairs.len() == 1
                    && mapping.pairs[0].value.is_some_and(|v| !yaml_node_is_block_collection(self.ast, v)));
        if (hint || options.yaml_compact && !single_pair)
            && let Some(start) = inline
            && let Some(width) = Inline::Compact.width(self.source, self.doc, self.ast, id)
            && start + width <= options.line_width
        {
            self.ast.node_mut(id).emit =
                YamlEmitPlan::rendered_shape(YamlRenderedKind::CompactCollection);
            return;
        }
        if hint {
            self.retain_entry(id);
            return;
        }
        match &node.kind {
            YamlAstKind::Mapping(mapping) => {
                for index in 0..mapping.pairs.len() {
                    let YamlAstKind::Mapping(mapping) = &self.ast.node(id).kind else {
                        unreachable!()
                    };
                    let pair = &mapping.pairs[index];
                    let Some(entry) = block_mapping_entry(self.source, self.doc, self.ast, pair)
                    else {
                        continue;
                    };
                    let value = entry.value;
                    let child = self.ast.node(value);
                    if !pair.explicit
                        && pair.key_requires_source(self.ast)
                        && matches!(
                            child.kind,
                            YamlAstKind::FlowMapping(_) | YamlAstKind::FlowSequence(_)
                        )
                    {
                        self.ast.node_mut(value).emit = YamlEmitPlan::PreserveSource;
                        continue;
                    }
                    let inline = pair.trailing_comment.is_none().then(|| {
                        let key = if pair.explicit {
                            0
                        } else {
                            pair.block_key(self.source, self.ast).chars().count()
                        };
                        column + key + 2
                    });
                    self.place(
                        value,
                        block.mapping_value(child, options.indent_width),
                        inline,
                    );
                }
            }
            YamlAstKind::Sequence(sequence) => {
                for part in sequence_parts(self.doc, id, sequence.items.len()) {
                    let SequencePart::Row(index) = part else {
                        continue;
                    };
                    let YamlAstKind::Sequence(sequence) = &self.ast.node(id).kind else {
                        unreachable!()
                    };
                    let item = &sequence.items[index];
                    let Some(value) = item.value else { continue };
                    let position = block.sequence_item(
                        self.ast.node(value),
                        item.value_on_marker_line,
                        options.indent_width,
                    );
                    self.place(
                        value,
                        position,
                        item.trailing_comment.is_none().then_some(column + 2),
                    );
                }
            }
            _ => unreachable!(),
        }
    }

    fn can_expand(&self, id: YamlNodeId) -> bool {
        let node = self.ast.node(id);
        if !has_block_entries(node)
            || node.must_preserve_source()
            || !CollectionProperties::for_node(self.source, node).is_empty()
            || flow_trailing_comment(&node.kind).is_some()
        {
            return false;
        }
        match &node.kind {
            YamlAstKind::FlowSequence(sequence) => !sequence.has_inner_trivia,
            YamlAstKind::FlowMapping(mapping) => {
                !flow_mapping_keeps_layout(self.source, self.ast, mapping)
                    // Alias keys have no supported block rewrite.
                    && !mapping.pairs.iter().any(|pair| matches!(self.ast.node(pair.key).kind, YamlAstKind::Alias(_)))
            }
            _ => false,
        }
    }

    fn expand(&mut self, id: YamlNodeId, block: BlockPosition) -> Option<()> {
        let column = block.column();
        let options = self.options;
        match &self.ast.node(id).kind {
            YamlAstKind::FlowSequence(sequence) => {
                for index in 0..sequence.entries.len() {
                    let YamlAstKind::FlowSequence(sequence) = &self.ast.node(id).kind else {
                        unreachable!()
                    };
                    let value = sequence.entries[index];
                    let child = self.ast.node(value);
                    let position = block.sequence_item(child, true, options.indent_width);
                    self.expanded_value(value, position, column + 2)?;
                }
            }
            YamlAstKind::FlowMapping(mapping) => {
                for index in 0..mapping.pairs.len() {
                    let YamlAstKind::FlowMapping(mapping) = &self.ast.node(id).kind else {
                        unreachable!()
                    };
                    let pair = &mapping.pairs[index];
                    let mut key = 0;
                    InlineOutput::Measure(&mut key).expanded_key(
                        self.source,
                        self.doc,
                        self.ast,
                        mapping,
                        pair,
                        column,
                    )?;
                    if let Some(value) = pair.value {
                        let start = column + key + 2;
                        // Shorthand pairs only move onto a dash when the
                        // complete pair fits there. The scalar can still
                        // choose a literal body at the new indentation.
                        if !mapping.braced
                            && start
                                + Inline::Block.width(self.source, self.doc, self.ast, value)?
                                > options.line_width
                        {
                            return None;
                        }
                        let position =
                            block.mapping_value(self.ast.node(value), options.indent_width);
                        self.expanded_value(value, position, start)?;
                    }
                }
            }
            _ => unreachable!(),
        }
        let node = self.ast.node_mut(id);
        node.emit = YamlEmitPlan::rendered_shape(YamlRenderedKind::BlockFlowCollection);
        Some(())
    }

    fn expanded_value(&mut self, id: YamlNodeId, block: BlockPosition, start: usize) -> Option<()> {
        self.ast.node_mut(id).set_block_indent(block.column());
        let node = self.ast.node(id);
        // A shorthand pair loses its enclosing brackets with the sequence.
        // Its value now follows the same layout rules as any block mapping.
        let expand = match &node.kind {
            YamlAstKind::FlowMapping(mapping) if !mapping.braced => true,
            _ => {
                let width = Inline::Block.width(self.source, self.doc, self.ast, id)?;
                has_block_entries(node) && start + width > self.options.line_width
            }
        };
        if expand {
            if !self.can_expand(id) {
                return None;
            }
            self.expand(id, block)?;
        }
        Some(())
    }

    fn yaml_scalar_emit_plan(
        &self,
        node: &YamlAstNode,
        scalar: &YamlScalar,
        options: FormatOptions,
    ) -> YamlEmitPlan {
        let state = self.doc.state(node.state);
        let markdown = yaml_scalar_is_markdown_target(self.source, self.doc, scalar, node);
        if scalar.body.is_some() {
            if markdown && markdown_block_scalar_body_is_empty(self.source, scalar) {
                // An embedded formatter still needs a literal block on the next pass.
                return if state.embedded_formatter.is_some() {
                    YamlEmitPlan::PreserveSource
                } else {
                    YamlEmitPlan::rendered_shape(YamlRenderedKind::EmptyMarkdownScalar)
                };
            }
            if state.embedded_formatter.is_some() {
                return if options.skip_embedded_formatters {
                    YamlEmitPlan::PreserveSource
                } else {
                    YamlEmitPlan::ExternalBlockScalar
                };
            }
            if let Some(nested) = scalar.nested {
                return YamlEmitPlan::NestedMarkdownBlockScalar { nested };
            }
        } else if markdown && scalar.value.is_empty() {
            return YamlEmitPlan::rendered_shape(YamlRenderedKind::EmptyMarkdownScalar);
        } else if markdown && inline_markdown_scalar_is_renderable(self.source, scalar) {
            return YamlEmitPlan::rendered_shape(YamlRenderedKind::InlineMarkdownScalar);
        } else if scalar.value.is_empty() && !scalar.has_properties() {
            return YamlEmitPlan::None;
        }
        YamlEmitPlan::rendered_shape(YamlRenderedKind::Scalar)
    }
}

// Empty collections have no block spelling. Leaving only the key or
// dash would replace their value with null, even on an over-width line.
fn has_block_entries(node: &YamlAstNode) -> bool {
    match &node.kind {
        YamlAstKind::FlowSequence(sequence) => !sequence.entries.is_empty(),
        YamlAstKind::FlowMapping(mapping) => !mapping.pairs.is_empty(),
        _ => false,
    }
}

fn yaml_flow_collection_has_source_newline(source: &SourceBuffer, node: &YamlAstNode) -> bool {
    let span = match &node.kind {
        YamlAstKind::FlowSequence(sequence) => sequence.value,
        YamlAstKind::FlowMapping(mapping) => mapping.value,
        _ => return false,
    };
    !span.is_empty() && source.line_at_byte(span.start()) != source.line_at_byte(span.end())
}

fn yaml_node_source_indent(source: &SourceBuffer, node: &YamlAstNode) -> usize {
    if let Some(indent) = node.source_indent() {
        return indent;
    }
    let line = source.line_at_byte(node.span.start());
    let indent = indentation(source.line_text(line));
    node.set_source_indent(indent);
    indent
}
