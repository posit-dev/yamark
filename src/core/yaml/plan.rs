//! YAML emission plans and contextual indentation.
//!
//! The planner borrows the parsed document, but has no input cursor or directive
//! engine. Parsing invokes it at the existing node-completion boundaries; this
//! ownership boundary does not add a source or AST traversal.

use super::block_scalar::{
    block_scalar_body_reindent_is_safe, block_scalar_following_comment_indent,
    inline_markdown_scalar_is_renderable, markdown_block_scalar_body_is_empty,
    resolve_inline_markdown_plan, yaml_scalar_keeps_parent_header, yaml_tag_is_markdown,
};
use super::flow_emit::{
    flow_sequence_item_offset, flow_trailing_comment, mapping_pair_child_indent,
    render_yaml_inline_node_width, scalar_has_properties, yaml_flow_collection_block_renderable,
    yaml_flow_collection_has_multiline_intent, yaml_node_has_properties, yaml_node_should_preserve,
    yaml_node_should_preserve_uncached_with_template_possible, yaml_node_source_indent,
};
use super::table::{
    compact_yaml_node_width, flow_table_sequence_renderable,
    yaml_block_collection_has_flow_collapse_hint, yaml_node_is_block_collection,
};
use super::{YamlParser, YamlTemplatePresence};
use crate::config::Config;
use crate::core::directives::DirectiveDelta;
use crate::core::document::{Document, FormatOptions};
use crate::core::source::{SourceBuffer, SourceSpan};
use crate::core::yaml_model::{
    YamlAstKind, YamlAstNode, YamlDocumentAst, YamlEmitPlan, YamlNodeId, YamlRenderedKind,
    YamlScalar,
};

#[derive(Clone, Copy)]
pub(super) enum YamlPlanRefresh {
    RetainCaches,
    Layout,
    Preservation,
}

impl YamlPlanRefresh {
    pub(super) fn for_delta(delta: &DirectiveDelta) -> Self {
        // Keep this exhaustive: a new directive field must be classified against
        // yaml_node_should_preserve_uncached_with_template_possible. Layout-only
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
            // an empty delta therefore refreshes layout; initial finalization
            // selects RetainCaches explicitly when no file policy changed.
            Self::Layout
        }
    }
}

#[derive(Clone, Copy)]
enum BlockPosition {
    Source,
    Nested(usize),
    AfterDash(usize),
}

pub(super) struct YamlPlanner<'a> {
    source: &'a SourceBuffer,
    options: FormatOptions,
    config: &'a Config,
    doc: &'a mut Document,
    ast: &'a mut YamlDocumentAst,
    template_presence: &'a YamlTemplatePresence,
}

impl<'a> YamlPlanner<'a> {
    pub(super) fn new(
        source: &'a SourceBuffer,
        options: FormatOptions,
        config: &'a Config,
        doc: &'a mut Document,
        ast: &'a mut YamlDocumentAst,
        template_presence: &'a YamlTemplatePresence,
    ) -> Self {
        Self {
            source,
            options,
            config,
            doc,
            ast,
            template_presence,
        }
    }

    pub(super) fn record_plan_trace(&mut self) {
        let mut rendered_scalars = 0usize;
        let mut rendered_flow = 0usize;
        let mut rendered_block_flow = 0usize;
        for node in &self.ast.nodes {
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
        self.doc.trace.planned_rendered_scalars = rendered_scalars;
        self.doc.trace.planned_rendered_flow_collections = rendered_flow;
        self.doc.trace.planned_rendered_block_flow_collections = rendered_block_flow;
    }

    pub(super) fn plan_yaml_emits(&mut self, refresh: YamlPlanRefresh) {
        match refresh {
            YamlPlanRefresh::RetainCaches => {}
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
        let replan_all = !matches!(refresh, YamlPlanRefresh::RetainCaches);
        let node_count = self.ast.nodes.len();
        for index in 0..node_count {
            let id = YamlNodeId::new(index);
            let needs_plan = replan_all || self.ast.node(id).must_preserve_source.is_none();
            if needs_plan {
                self.plan_yaml_node_emit(id);
            }
        }
        // Children precede their containing block nodes in the parsed AST.
        // Compute this once so nested containers do not rescan their subtrees.
        for index in 0..node_count {
            let id = YamlNodeId::new(index);
            let node = self.ast.node(id);
            let requires_source_indent = matches!(node.emit, YamlEmitPlan::PreserveSource)
                || match &node.kind {
                    YamlAstKind::Mapping(mapping) => mapping.pairs.iter().any(|pair| {
                        pair.key_node
                            .is_some_and(|key| self.ast.node(key).requires_source_indent)
                            || pair.value.is_none_or(|value| {
                                let value = self.ast.node(value);
                                value.requires_source_indent
                                    || yaml_scalar_keeps_parent_header(
                                        value,
                                        pair.line,
                                        pair.trailing_comment,
                                    )
                            })
                    }),
                    YamlAstKind::Sequence(sequence) => sequence.items.iter().any(|item| {
                        item.value.is_none_or(|value| {
                            let value = self.ast.node(value);
                            value.requires_source_indent
                                || yaml_scalar_keeps_parent_header(
                                    value,
                                    item.line,
                                    item.trailing_comment,
                                )
                        })
                    }),
                    YamlAstKind::Opaque(_) => true,
                    YamlAstKind::Scalar(scalar) => {
                        block_scalar_following_comment_indent(self.source, scalar).is_some()
                    }
                    YamlAstKind::Empty
                    | YamlAstKind::Alias(_)
                    | YamlAstKind::FlowSequence(_)
                    | YamlAstKind::FlowMapping(_) => false,
                };
            self.ast.node_mut(id).requires_source_indent = requires_source_indent;
        }
        let root_count = self.ast.roots.len();
        for index in 0..root_count {
            if let Some(root) = self.ast.roots[index].node {
                self.plan_yaml_contextual_subtree(root, BlockPosition::Source);
            }
        }
    }

    fn plan_yaml_node_emit(&mut self, id: YamlNodeId) {
        if id.index() >= self.ast.nodes.len() {
            return;
        }
        let must_preserve_source =
            if let Some(must_preserve_source) = self.ast.node(id).must_preserve_source {
                must_preserve_source
            } else {
                let node = self.ast.node(id);
                self.yaml_node_should_preserve_uncached(node)
            };
        self.ast.node_mut(id).must_preserve_source = Some(must_preserve_source);
        let plan = self.yaml_emit_plan_for(id);
        self.set_yaml_emit_plan(id, plan);
        if matches!(
            self.ast.node(id).emit,
            YamlEmitPlan::Rendered(YamlRenderedKind::InlineMarkdownScalar)
        ) {
            let node = self.ast.node(id);
            let state = self.doc.state(node.state);
            let options = state.markdown_options(state.yaml_options(self.options));
            resolve_inline_markdown_plan(self.source, self.ast.node_mut(id), options);
        }
    }

    fn set_yaml_emit_plan(&mut self, id: YamlNodeId, plan: YamlEmitPlan) {
        self.doc.yaml_may_need_markdown_finalization |= matches!(
            plan,
            YamlEmitPlan::Rendered(YamlRenderedKind::InlineMarkdownScalar)
                | YamlEmitPlan::NestedMarkdownBlockScalar { .. }
        );
        self.ast.node_mut(id).emit = plan;
    }

    fn yaml_node_should_preserve_uncached(&self, node: &YamlAstNode) -> bool {
        yaml_node_should_preserve_uncached_with_template_possible(
            self.source,
            self.doc,
            node,
            self.template_presence
                .spans_possible_for_state(self.doc, self.config, node.state),
        )
    }

    fn plan_yaml_contextual_child_emits(&mut self, id: YamlNodeId) {
        let node = self.ast.node(id);
        let options = self.doc.state(node.state).yaml_options(self.options);
        match &node.kind {
            YamlAstKind::Mapping(mapping) => {
                let indent = mapping.indent;
                let pair_count = mapping.pairs.len();
                for index in 0..pair_count {
                    let (key, trailing_comment, value) = {
                        let YamlAstKind::Mapping(mapping) = &self.ast.node(id).kind else {
                            unreachable!("YAML mapping node changed during planning");
                        };
                        let pair = &mapping.pairs[index];
                        (pair.key, pair.trailing_comment, pair.value)
                    };
                    if let Some((value, plan)) = self.yaml_mapping_value_context_plan(
                        key,
                        trailing_comment,
                        value,
                        indent,
                        options,
                    ) {
                        self.set_yaml_emit_plan(value, plan);
                    }
                }
            }
            YamlAstKind::Sequence(sequence) => {
                let indent = sequence.indent;
                let item_count = sequence.items.len();
                for index in 0..item_count {
                    let (trailing_comment, value, value_on_marker_line) = {
                        let YamlAstKind::Sequence(sequence) = &self.ast.node(id).kind else {
                            unreachable!("YAML sequence node changed during planning");
                        };
                        let item = &sequence.items[index];
                        (item.trailing_comment, item.value, item.value_on_marker_line)
                    };
                    if let Some((value, plan)) = self.yaml_sequence_item_context_plan(
                        trailing_comment,
                        value,
                        value_on_marker_line,
                        indent,
                        options,
                    ) {
                        self.set_yaml_emit_plan(value, plan);
                    }
                }
            }
            _ => {}
        }
    }

    fn plan_yaml_contextual_subtree(&mut self, id: YamlNodeId, position: BlockPosition) {
        let node = self.ast.node(id);
        let forced_indent = match position {
            BlockPosition::Source => None,
            BlockPosition::Nested(indent) => Some(indent),
            BlockPosition::AfterDash(indent) => Some(indent + 2),
        }
        .filter(|_| !node.requires_source_indent);
        let options = self.doc.state(node.state).yaml_options(self.options);
        match &node.kind {
            YamlAstKind::Mapping(mapping) => {
                let indent = forced_indent.unwrap_or(mapping.indent);
                let pair_count = mapping.pairs.len();
                for index in 0..pair_count {
                    let (key, trailing_comment, value) = {
                        let YamlAstKind::Mapping(mapping) = &self.ast.node(id).kind else {
                            unreachable!("YAML mapping node changed during planning");
                        };
                        let pair = &mapping.pairs[index];
                        (pair.key, pair.trailing_comment, pair.value)
                    };
                    if let Some((value, plan)) = self.yaml_mapping_value_context_plan(
                        key,
                        trailing_comment,
                        value,
                        indent,
                        options,
                    ) {
                        self.set_yaml_emit_plan(value, plan);
                    }
                    if let Some(value) = value {
                        let child = self.ast.node(value);
                        // In "- key:" the emitter aligns a block sequence's
                        // dashes with the key.
                        let child_indent = if matches!(position, BlockPosition::AfterDash(_))
                            && matches!(child.kind, YamlAstKind::Sequence(_))
                        {
                            indent
                        } else {
                            mapping_pair_child_indent(child, indent + options.indent_width)
                        };
                        self.plan_yaml_block_child(
                            value,
                            trailing_comment,
                            BlockPosition::Nested(child_indent),
                        );
                    }
                }
            }
            YamlAstKind::Sequence(sequence) => {
                let indent = forced_indent.unwrap_or(sequence.indent);
                let item_count = sequence.items.len();
                for index in 0..item_count {
                    let (trailing_comment, value, value_on_marker_line) = {
                        let YamlAstKind::Sequence(sequence) = &self.ast.node(id).kind else {
                            unreachable!("YAML sequence node changed during planning");
                        };
                        let item = &sequence.items[index];
                        (item.trailing_comment, item.value, item.value_on_marker_line)
                    };
                    if let Some((value, plan)) = self.yaml_sequence_item_context_plan(
                        trailing_comment,
                        value,
                        value_on_marker_line,
                        indent,
                        options,
                    ) {
                        self.set_yaml_emit_plan(value, plan);
                    }
                    if let Some(value) = value {
                        let position = if value_on_marker_line
                            && matches!(self.ast.node(value).kind, YamlAstKind::Mapping(_))
                        {
                            BlockPosition::AfterDash(indent)
                        } else {
                            BlockPosition::Nested(indent + options.indent_width)
                        };
                        self.plan_yaml_block_child(value, trailing_comment, position);
                    }
                }
            }
            _ => {}
        }
    }

    fn yaml_mapping_value_context_plan(
        &self,
        key: SourceSpan,
        trailing_comment: Option<SourceSpan>,
        value: Option<YamlNodeId>,
        mapping_indent: usize,
        options: FormatOptions,
    ) -> Option<(YamlNodeId, YamlEmitPlan)> {
        let value = value?;
        let value_node = self.ast.node(value);
        match &value_node.kind {
            YamlAstKind::Scalar(scalar)
                if matches!(
                    value_node.emit,
                    YamlEmitPlan::Rendered(
                        YamlRenderedKind::EmptyMarkdownScalar
                            | YamlRenderedKind::InlineMarkdownScalar
                            | YamlRenderedKind::Scalar,
                    )
                ) =>
            {
                let state = self.doc.state(value_node.state);
                let value_options = state.yaml_options(options);
                let body_indent =
                    mapping_pair_child_indent(value_node, mapping_indent + options.indent_width);
                Some((
                    value,
                    self.yaml_scalar_emit_plan(
                        scalar,
                        value_node,
                        state,
                        value_options,
                        Some(body_indent),
                    ),
                ))
            }
            YamlAstKind::FlowSequence(_) | YamlAstKind::FlowMapping(_) => {
                let key = self.source.slice(key).trim_ascii();
                let inline_column = mapping_indent + key.chars().count() + 2;
                let block_indent =
                    mapping_pair_child_indent(value_node, mapping_indent + options.indent_width);
                Some((
                    value,
                    self.yaml_flow_collection_plan(
                        value,
                        inline_column,
                        block_indent,
                        trailing_comment,
                        options,
                    ),
                ))
            }
            YamlAstKind::Mapping(_) | YamlAstKind::Sequence(_) => {
                if yaml_block_collection_has_flow_collapse_hint(value_node) {
                    let available_width = options.line_width.saturating_sub(
                        mapping_indent + self.source.slice(key).trim_ascii().chars().count() + 2,
                    );
                    return Some((
                        value,
                        self.yaml_flow_collapse_hint_emit_plan(value, available_width),
                    ));
                }
                if trailing_comment.is_none()
                    && self
                        .doc
                        .state(value_node.state)
                        .yaml_options(options)
                        .yaml_compact
                    && !yaml_node_has_properties(self.source, value_node)
                    && matches!(
                        value_node.emit,
                        YamlEmitPlan::Rendered(YamlRenderedKind::CompactCollection)
                    )
                {
                    let available_width = options.line_width.saturating_sub(
                        mapping_indent + self.source.slice(key).trim_ascii().chars().count() + 2,
                    );
                    if compact_yaml_node_width(self.source, self.doc, self.ast, value)
                        .is_some_and(|width| width <= available_width)
                    {
                        return Some((
                            value,
                            YamlEmitPlan::rendered_shape(YamlRenderedKind::CompactCollection),
                        ));
                    }
                }
                if matches!(
                    value_node.emit,
                    YamlEmitPlan::Rendered(YamlRenderedKind::CompactCollection)
                ) {
                    return Some((value, YamlEmitPlan::None));
                }
                None
            }
            _ => None,
        }
    }

    fn yaml_sequence_item_context_plan(
        &self,
        trailing_comment: Option<SourceSpan>,
        value: Option<YamlNodeId>,
        value_on_marker_line: bool,
        sequence_indent: usize,
        options: FormatOptions,
    ) -> Option<(YamlNodeId, YamlEmitPlan)> {
        let value = value?;
        let value_node = self.ast.node(value);
        match &value_node.kind {
            YamlAstKind::Scalar(scalar)
                if matches!(
                    value_node.emit,
                    YamlEmitPlan::Rendered(
                        YamlRenderedKind::EmptyMarkdownScalar
                            | YamlRenderedKind::InlineMarkdownScalar
                            | YamlRenderedKind::Scalar,
                    )
                ) =>
            {
                let state = self.doc.state(value_node.state);
                let value_options = state.yaml_options(options);
                Some((
                    value,
                    self.yaml_scalar_emit_plan(
                        scalar,
                        value_node,
                        state,
                        value_options,
                        Some(sequence_indent + options.indent_width),
                    ),
                ))
            }
            YamlAstKind::FlowSequence(_) | YamlAstKind::FlowMapping(_) => Some((
                value,
                self.yaml_flow_collection_plan(
                    value,
                    sequence_indent + 2,
                    sequence_indent + flow_sequence_item_offset(value_node, options),
                    trailing_comment,
                    options,
                ),
            )),
            YamlAstKind::Mapping(_) | YamlAstKind::Sequence(_) => {
                if yaml_block_collection_has_flow_collapse_hint(value_node) {
                    let available_width = options.line_width.saturating_sub(sequence_indent + 2);
                    return Some((
                        value,
                        self.yaml_flow_collapse_hint_emit_plan(value, available_width),
                    ));
                }
                // Braces do not shorten a mapping already on the dash's line.
                if value_on_marker_line
                    && matches!(
                        value_node.emit,
                        YamlEmitPlan::Rendered(YamlRenderedKind::CompactCollection)
                    )
                    && let YamlAstKind::Mapping(mapping) = &value_node.kind
                    && mapping.pairs.len() == 1
                    && mapping.pairs[0]
                        .value
                        .is_some_and(|value| !yaml_node_is_block_collection(self.ast, value))
                {
                    return Some((value, YamlEmitPlan::None));
                }
                if trailing_comment.is_none()
                    && self
                        .doc
                        .state(value_node.state)
                        .yaml_options(options)
                        .yaml_compact
                    && !yaml_node_has_properties(self.source, value_node)
                    && matches!(
                        value_node.emit,
                        YamlEmitPlan::Rendered(YamlRenderedKind::CompactCollection)
                    )
                {
                    let available_width = options.line_width.saturating_sub(sequence_indent + 2);
                    if compact_yaml_node_width(self.source, self.doc, self.ast, value)
                        .is_some_and(|width| width <= available_width)
                    {
                        return Some((
                            value,
                            YamlEmitPlan::rendered_shape(YamlRenderedKind::CompactCollection),
                        ));
                    }
                }
                if matches!(
                    value_node.emit,
                    YamlEmitPlan::Rendered(YamlRenderedKind::CompactCollection)
                ) {
                    return Some((value, YamlEmitPlan::None));
                }
                None
            }
            _ => None,
        }
    }

    fn plan_yaml_block_child(
        &mut self,
        value: YamlNodeId,
        trailing_comment: Option<SourceSpan>,
        position: BlockPosition,
    ) {
        let child = self.ast.node(value);
        if !matches!(
            child.kind,
            YamlAstKind::Mapping(_) | YamlAstKind::Sequence(_)
        ) {
            return;
        }
        // A trailing comment keeps the child on the next line, at the
        // parent's chosen indent, even when it has a compact plan.
        let compact = trailing_comment.is_none()
            && matches!(
                child.emit,
                YamlEmitPlan::Rendered(YamlRenderedKind::CompactCollection)
            );
        self.plan_yaml_contextual_subtree(
            value,
            if compact {
                BlockPosition::Source
            } else {
                position
            },
        );
    }

    fn yaml_emit_plan_for(&self, id: YamlNodeId) -> YamlEmitPlan {
        let node = self.ast.node(id);
        if yaml_node_should_preserve(self.source, self.doc, node) {
            return YamlEmitPlan::PreserveSource;
        }

        let state = self.doc.state(node.state);
        let options = state.yaml_options(self.options);
        match &node.kind {
            YamlAstKind::Scalar(scalar) => {
                self.yaml_scalar_emit_plan(scalar, node, state, options, None)
            }
            YamlAstKind::Sequence(sequence) => {
                if yaml_block_collection_has_flow_collapse_hint(node) {
                    let available_width = options
                        .line_width
                        .saturating_sub(yaml_node_source_indent(self.source, node));
                    return self.yaml_flow_collapse_hint_emit_plan(id, available_width);
                }
                if let Some(compact_table) = state.table_compact {
                    if flow_table_sequence_renderable(
                        self.source,
                        self.doc,
                        self.ast,
                        sequence,
                        compact_table,
                    )
                    .is_some()
                    {
                        return YamlEmitPlan::rendered_shape(YamlRenderedKind::Table);
                    }
                    return YamlEmitPlan::PreserveSource;
                }
                if options.yaml_compact
                    && compact_yaml_node_width(self.source, self.doc, self.ast, id).is_some_and(
                        |width| {
                            width
                                <= options
                                    .line_width
                                    .saturating_sub(yaml_node_source_indent(self.source, node))
                        },
                    )
                {
                    return YamlEmitPlan::rendered_shape(YamlRenderedKind::CompactCollection);
                }
                YamlEmitPlan::None
            }
            YamlAstKind::Mapping(_) => {
                if yaml_block_collection_has_flow_collapse_hint(node) {
                    let available_width = options
                        .line_width
                        .saturating_sub(yaml_node_source_indent(self.source, node));
                    return self.yaml_flow_collapse_hint_emit_plan(id, available_width);
                }
                if options.yaml_compact
                    && compact_yaml_node_width(self.source, self.doc, self.ast, id).is_some_and(
                        |width| {
                            width
                                <= options
                                    .line_width
                                    .saturating_sub(yaml_node_source_indent(self.source, node))
                        },
                    )
                {
                    return YamlEmitPlan::rendered_shape(YamlRenderedKind::CompactCollection);
                }
                YamlEmitPlan::None
            }
            YamlAstKind::FlowSequence(_) | YamlAstKind::FlowMapping(_) => {
                let indent = yaml_node_source_indent(self.source, node);
                self.yaml_flow_collection_plan(
                    id,
                    indent,
                    indent,
                    flow_trailing_comment(&node.kind),
                    options,
                )
            }
            _ => YamlEmitPlan::None,
        }
    }

    // The source indentation gives only a provisional plan. A parent can move
    // the collection far enough right that its children cannot expand there.
    fn yaml_flow_collection_plan(
        &self,
        id: YamlNodeId,
        inline_column: usize,
        block_indent: usize,
        trailing_comment: Option<SourceSpan>,
        options: FormatOptions,
    ) -> YamlEmitPlan {
        let node = self.ast.node(id);
        let state = self.doc.state(node.state);
        if state.table_compact.is_some() || yaml_node_should_preserve(self.source, self.doc, node) {
            return YamlEmitPlan::PreserveSource;
        }
        let options = state.yaml_options(options);
        let multiline = yaml_flow_collection_has_multiline_intent(self.source, node, options);
        // A rejected multiline expansion preserves the complete entry. Decide
        // that before indent propagation by requiring its nested collections
        // to support block form without relying on spare inline space.
        let available_width = if multiline {
            0
        } else {
            options.line_width.saturating_sub(block_indent)
        };
        let width = render_yaml_inline_node_width(self.source, self.doc, self.ast, id);
        if let Some(width) = width
            && (multiline || inline_column + width > options.line_width)
            && trailing_comment.is_none()
            && yaml_flow_collection_block_renderable(
                self.source,
                self.doc,
                self.ast,
                id,
                available_width,
                options,
            )
            .is_some()
        {
            return YamlEmitPlan::rendered_shape(YamlRenderedKind::BlockFlowCollection);
        }
        if multiline {
            YamlEmitPlan::PreserveSource
        } else if width.is_some() {
            YamlEmitPlan::rendered_shape(YamlRenderedKind::FlowCollection)
        } else {
            YamlEmitPlan::None
        }
    }

    fn yaml_flow_collapse_hint_emit_plan(
        &self,
        id: YamlNodeId,
        available_width: usize,
    ) -> YamlEmitPlan {
        if compact_yaml_node_width(self.source, self.doc, self.ast, id)
            .is_some_and(|width| width <= available_width)
        {
            return YamlEmitPlan::rendered_shape(YamlRenderedKind::CompactCollection);
        }
        YamlEmitPlan::PreserveSource
    }

    fn yaml_scalar_emit_plan(
        &self,
        scalar: &YamlScalar,
        _node: &YamlAstNode,
        state: &crate::core::directives::DirectiveState,
        options: FormatOptions,
        body_indent: Option<usize>,
    ) -> YamlEmitPlan {
        let tagged_markdown = scalar
            .tag
            .is_some_and(|tag| yaml_tag_is_markdown(self.source.slice(tag)));
        if scalar.value.is_empty() && (state.markdown_target || tagged_markdown) {
            return YamlEmitPlan::rendered_shape(YamlRenderedKind::EmptyMarkdownScalar);
        }
        if scalar.body.is_some()
            && (state.markdown_target || tagged_markdown)
            && markdown_block_scalar_body_is_empty(self.source, scalar)
        {
            return YamlEmitPlan::rendered_shape(YamlRenderedKind::EmptyMarkdownScalar);
        }
        if scalar.body.is_none()
            && (state.markdown_target || tagged_markdown)
            && inline_markdown_scalar_is_renderable(self.source, scalar)
        {
            return YamlEmitPlan::rendered_shape(YamlRenderedKind::InlineMarkdownScalar);
        }
        if scalar.body.is_some()
            && state.embedded_formatter.is_some()
            && options.skip_embedded_formatters
        {
            return YamlEmitPlan::PreserveSource;
        }
        if scalar.body.is_some() && state.embedded_formatter.is_some() {
            return YamlEmitPlan::ExternalBlockScalar;
        }
        if scalar.body.is_some() {
            if let Some(nested) = scalar.nested {
                return YamlEmitPlan::NestedMarkdownBlockScalar { nested };
            }
            if !block_scalar_body_reindent_is_safe(self.source, scalar, body_indent, options) {
                return YamlEmitPlan::PreserveSource;
            }
            return YamlEmitPlan::rendered_shape(YamlRenderedKind::Scalar);
        }
        if scalar.value.is_empty() && scalar_has_properties(scalar) {
            return YamlEmitPlan::rendered_shape(YamlRenderedKind::Scalar);
        }
        if scalar.value.is_empty() {
            return YamlEmitPlan::None;
        }
        YamlEmitPlan::rendered_shape(YamlRenderedKind::Scalar)
    }
}

// Keep recognition and planning interleaved at the existing boundaries. These
// adapters borrow a planner only for the operation; they do not copy an AST,
// allocate a second representation, or scan nodes on construction.
impl<'src, 'cfg> YamlParser<'src, 'cfg> {
    fn planner(&mut self) -> YamlPlanner<'_> {
        YamlPlanner::new(
            self.source,
            self.options,
            self.config,
            &mut self.doc,
            &mut self.ast,
            &self.template_presence,
        )
    }

    pub(super) fn record_plan_trace(&mut self) {
        self.planner().record_plan_trace();
    }

    pub(super) fn plan_yaml_emits(&mut self, refresh: YamlPlanRefresh) {
        self.planner().plan_yaml_emits(refresh);
    }

    pub(super) fn push_planned_yaml_node(&mut self, node: YamlAstNode) -> YamlNodeId {
        let id = self.ast.push_node(node);
        if self.plan_emits {
            self.planner().plan_yaml_node_emit(id);
        }
        id
    }

    pub(super) fn plan_parsed_yaml_flow_nodes(&mut self) {
        let mut ids = std::mem::take(&mut self.flow_collection_nodes);
        if self.plan_emits {
            let mut planner = self.planner();
            for id in ids.iter().copied() {
                planner.plan_yaml_node_emit(id);
            }
        }
        ids.clear();
        self.flow_collection_nodes = ids;
    }

    pub(super) fn plan_yaml_contextual_child_emits(&mut self, id: YamlNodeId) {
        if self.plan_emits {
            self.planner().plan_yaml_contextual_child_emits(id);
        }
    }

    pub(super) fn plan_yaml_sequence_emit(&mut self, id: YamlNodeId) {
        if self.plan_emits {
            let mut planner = self.planner();
            planner.plan_yaml_node_emit(id);
            planner.plan_yaml_contextual_child_emits(id);
        }
    }
}
