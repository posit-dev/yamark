//! One inline traversal for measuring and writing YAML. Widths cache
//! the same spelling, separators and eligibility checks used by emission.

use super::policy::{
    CollectionProperties, flow_mapping_keeps_layout, flow_trailing_comment,
    yaml_scalar_is_markdown_target,
};
use super::scalar::{
    emit_yaml_scalar_inline_into, plain_scalar_below, quoted_marker_key,
    render_yaml_scalar_inline_width,
};
use crate::core::document::Document;
use crate::core::source::SourceBuffer;
use crate::core::yaml_model::{
    YamlAstKind, YamlAstNode, YamlDocumentAst, YamlFlowMapping, YamlFlowPair, YamlMappingPair,
    YamlNodeId, YamlScalarStyle,
};

pub(super) fn compact_root_collection_allowed(ast: &YamlDocumentAst, id: YamlNodeId) -> bool {
    match &ast.node(id).kind {
        YamlAstKind::Mapping(mapping) => {
            mapping.pairs.len() > 1
                && mapping.pairs.iter().all(|pair| {
                    pair.value
                        .is_some_and(|value| compact_root_child_allowed(ast, value))
                })
        }
        YamlAstKind::Sequence(sequence) => sequence.items.iter().all(|item| {
            item.value
                .is_some_and(|value| compact_root_child_allowed(ast, value))
        }),
        _ => true,
    }
}

fn compact_root_child_allowed(ast: &YamlDocumentAst, id: YamlNodeId) -> bool {
    // Keep the root layout stable when a child collection collapses to flow.
    !matches!(
        ast.node(id).kind,
        YamlAstKind::Mapping(_)
            | YamlAstKind::Sequence(_)
            | YamlAstKind::FlowMapping(_)
            | YamlAstKind::FlowSequence(_)
    )
}

pub(super) fn yaml_node_is_block_collection(ast: &YamlDocumentAst, id: YamlNodeId) -> bool {
    matches!(
        ast.node(id).kind,
        YamlAstKind::Mapping(_) | YamlAstKind::Sequence(_)
    )
}

pub(super) fn yaml_block_collection_has_flow_collapse_hint(node: &YamlAstNode) -> bool {
    match &node.kind {
        YamlAstKind::Mapping(mapping) => mapping.flow_collapse_hint.is_some(),
        YamlAstKind::Sequence(sequence) => sequence.flow_collapse_hint.is_some(),
        _ => false,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Collapse {
    Automatic,
    Repair,
}

impl Collapse {
    fn for_node(self, node: &YamlAstNode) -> Self {
        // An unmatched opener requests flow style for the entire collection,
        // including short values below keys in nested mappings.
        if yaml_block_collection_has_flow_collapse_hint(node) {
            Self::Repair
        } else {
            self
        }
    }
}

pub(super) fn compact_mapping_pair(
    source: &SourceBuffer,
    ast: &YamlDocumentAst,
    pair: &YamlMappingPair,
    collapse: Collapse,
) -> Option<(YamlNodeId, YamlNodeId)> {
    // An absent key represents null. Treating its empty span as a string
    // would introduce a different key when adding braces.
    let key = pair.key_node?;
    let value = pair.value?;
    let node = ast.node(value);
    // Compaction replaces the whole span between an explicit key and its
    // value indicator, including any intervening comments.
    if pair.explicit && source.as_str()[pair.key.end()..pair.colon.start()].contains('#') {
        return None;
    }
    if pair.key_requires_source(ast)
        || ast.node(key).must_preserve_source()
        || !pair.leading_trivia.is_empty()
        || pair.trailing_comment.is_some()
        || node.must_preserve_source()
        || (collapse == Collapse::Automatic && plain_scalar_below(node, pair.line))
    {
        return None;
    }
    Some((key, value))
}

fn can_embed_in_flow(source: &SourceBuffer, document: &Document, node: &YamlAstNode) -> bool {
    // A trailing comment needs its own line ending. A Markdown target needs
    // its own scalar emitter, and its directive must still reach that scalar.
    flow_trailing_comment(&node.kind).is_none()
        && !matches!(&node.kind, YamlAstKind::Scalar(scalar)
            if yaml_scalar_is_markdown_target(source, document.state(node.state), scalar))
}

pub(super) fn flow_key_separator(key: &YamlAstNode) -> &'static str {
    // A colon adjacent to an alias is part of its name.
    match key.kind {
        YamlAstKind::Alias(_) => " :",
        _ => ":",
    }
}

/// The outer value and the elements of a flow collection have different
/// quoting rules. Compact converts block containers using those same elements.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Inline {
    Block,
    Flow,
    Compact,
}

impl Inline {
    // A block collection has one possible inline spelling, available only
    // to compaction. A table cell cannot use that width to render a block.
    fn for_node(self, ast: &YamlDocumentAst, id: YamlNodeId) -> Option<Self> {
        match (self, yaml_node_is_block_collection(ast, id)) {
            (Self::Block | Self::Flow, true) => None,
            (Self::Compact, false) => Some(Self::Flow),
            _ => Some(self),
        }
    }

    pub(super) fn width(
        self,
        source: &SourceBuffer,
        document: &Document,
        ast: &YamlDocumentAst,
        id: YamlNodeId,
    ) -> Option<usize> {
        let node = ast.node(id);
        let style = self.for_node(ast, id)?;
        let cached = match style {
            Self::Block => node.inline_width(),
            Self::Flow | Self::Compact => node.flow_inline_width(),
        };
        if let Some(width) = cached {
            return width;
        }
        let mut width = 0;
        let width = InlineOutput::Measure(&mut width)
            .render(source, document, ast, id, style)
            .map(|_| width);
        match style {
            Self::Block => node.set_inline_width(width),
            Self::Flow | Self::Compact => node.set_flow_inline_width(width),
        }
        width
    }

    pub(super) fn emit(
        self,
        out: &mut String,
        source: &SourceBuffer,
        document: &Document,
        ast: &YamlDocumentAst,
        id: YamlNodeId,
    ) -> Option<()> {
        let style = self.for_node(ast, id)?;
        let start = out.len();
        if InlineOutput::Write(out)
            .render(source, document, ast, id, style)
            .is_none()
        {
            out.truncate(start);
            return None;
        }
        Some(())
    }
}

pub(super) enum InlineOutput<'a> {
    Measure(&'a mut usize),
    Write(&'a mut String),
}

impl InlineOutput<'_> {
    pub(super) fn expanded_key(
        &mut self,
        source: &SourceBuffer,
        document: &Document,
        ast: &YamlDocumentAst,
        mapping: &YamlFlowMapping,
        pair: &YamlFlowPair,
        column: usize,
    ) -> Option<()> {
        let key = ast.node(pair.key);
        if !mapping.braced {
            // A shorthand pair can keep its authored key, including quotes
            // in ["x":1]. The block writer adds separation after the colon.
            if pair.explicit
                || !matches!(&key.kind, YamlAstKind::Scalar(scalar)
                    if !scalar.has_properties() && !scalar.value.is_empty())
            {
                return None;
            }
            self.text(source.slice(key.span).trim_ascii());
            return Some(());
        }
        if column == 0
            && let YamlAstKind::Scalar(scalar) = &key.kind
            && let Some(quoted) = quoted_marker_key(source, scalar)
        {
            self.text(&quoted);
            return Some(());
        }
        self.element(source, document, ast, pair.key)
    }

    fn text(&mut self, text: &str) {
        match self {
            Self::Measure(width) => **width += text.chars().count(),
            Self::Write(out) => out.push_str(text),
        }
    }

    fn element(
        &mut self,
        source: &SourceBuffer,
        document: &Document,
        ast: &YamlDocumentAst,
        id: YamlNodeId,
    ) -> Option<()> {
        match self {
            Self::Measure(width) => {
                **width += Inline::Flow.width(source, document, ast, id)?;
                Some(())
            }
            Self::Write(_) => self.render(source, document, ast, id, Inline::Flow),
        }
    }

    fn render(
        &mut self,
        source: &SourceBuffer,
        document: &Document,
        ast: &YamlDocumentAst,
        id: YamlNodeId,
        style: Inline,
    ) -> Option<()> {
        let node = ast.node(id);
        if style == Inline::Compact {
            return self.compact(source, document, ast, node, Collapse::Automatic);
        }
        let flow = style == Inline::Flow;
        if flow && !can_embed_in_flow(source, document, node) {
            return None;
        }
        if matches!(&node.kind, YamlAstKind::Scalar(scalar) if scalar.value.is_empty() && scalar.has_properties())
        {
            return None;
        }
        if node.must_preserve_source() {
            let value = match &node.kind {
                YamlAstKind::Scalar(scalar) => scalar.value,
                YamlAstKind::Alias(alias) => alias.value,
                YamlAstKind::FlowSequence(sequence) => sequence.value,
                YamlAstKind::FlowMapping(mapping) => mapping.value,
                _ => node.span,
            };
            self.text(source.slice(value).trim_ascii());
            return Some(());
        }
        match &node.kind {
            YamlAstKind::Scalar(scalar) => {
                if scalar.header.is_some()
                    || scalar.value.is_empty()
                    || scalar.trailing_comment.is_some()
                    || (flow
                        && scalar.style == YamlScalarStyle::Plain
                        && source.slice(scalar.value).contains(['\n', '\r']))
                {
                    return None;
                }
                match self {
                    Self::Measure(width) => {
                        **width += render_yaml_scalar_inline_width(source, scalar, flow)?
                    }
                    Self::Write(out) => emit_yaml_scalar_inline_into(out, source, scalar, flow)?,
                }
            }
            YamlAstKind::Alias(alias) => {
                if alias.trailing_comment.is_some() {
                    return None;
                }
                self.text(source.slice(alias.value).trim_ascii());
            }
            YamlAstKind::FlowSequence(sequence) => {
                if sequence.has_inner_trivia {
                    return None;
                }
                self.properties(source, node, style)?;
                self.text("[");
                for (index, entry) in sequence.entries.iter().enumerate() {
                    self.separator(index);
                    self.element(source, document, ast, *entry)?;
                }
                self.text("]");
            }
            YamlAstKind::FlowMapping(mapping) => {
                if flow_mapping_keeps_layout(source, ast, mapping) {
                    return None;
                }
                if mapping.braced {
                    self.properties(source, node, style)?;
                    self.text("{");
                } else {
                    // A shorthand entry is a single pair. Keep its spelling
                    // when either side has no inline form, as in [: value].
                    let pair = &mapping.pairs[0];
                    let inline = |id| Inline::Flow.width(source, document, ast, id).is_some();
                    if pair.explicit || !inline(pair.key) || !inline(pair.value?) {
                        self.text(source.slice(mapping.value).trim_ascii());
                        return Some(());
                    }
                }
                // Shorthand uses the same pair spelling with or without
                // compaction. A parent can bring it into a compact list.
                for (index, pair) in mapping.pairs.iter().enumerate() {
                    self.separator(index);
                    self.element(source, document, ast, pair.key)?;
                    self.text(flow_key_separator(ast.node(pair.key)));
                    if let Some(value) = pair.value {
                        self.text(" ");
                        self.element(source, document, ast, value)?;
                    }
                }
                if mapping.braced {
                    self.text("}");
                }
            }
            _ => return None,
        }
        Some(())
    }

    fn separator(&mut self, index: usize) {
        if index > 0 {
            self.text(", ");
        }
    }

    fn properties(
        &mut self,
        source: &SourceBuffer,
        node: &YamlAstNode,
        style: Inline,
    ) -> Option<()> {
        let CollectionProperties { tag, anchor } = CollectionProperties::for_node(source, node);
        if tag.is_some() {
            return None;
        }
        if let Some(anchor) = anchor {
            if style == Inline::Flow {
                return None;
            }
            self.text(source.slice(anchor));
            self.text(" ");
        }
        Some(())
    }

    fn compact(
        &mut self,
        source: &SourceBuffer,
        document: &Document,
        ast: &YamlDocumentAst,
        node: &YamlAstNode,
        collapse: Collapse,
    ) -> Option<()> {
        let collapse = collapse.for_node(node);
        if node.must_preserve_source()
            || !CollectionProperties::for_node(source, node).is_empty()
            || !node.leading_trivia.is_empty()
        {
            return None;
        }
        match &node.kind {
            YamlAstKind::Mapping(mapping) if !mapping.pairs.is_empty() => {
                self.text("{");
                for (index, pair) in mapping.pairs.iter().enumerate() {
                    let (key, value) = compact_mapping_pair(source, ast, pair, collapse)?;
                    self.separator(index);
                    self.element(source, document, ast, key)?;
                    self.text(": ");
                    self.compact_value(source, document, ast, value, collapse)?;
                }
                self.text("}");
            }
            YamlAstKind::Sequence(sequence) if !sequence.items.is_empty() => {
                self.text("[");
                for (index, item) in sequence.items.iter().enumerate() {
                    let value = item.value?;
                    if !item.leading_trivia.is_empty()
                        || item.trailing_comment.is_some()
                        || ast.node(value).must_preserve_source()
                    {
                        return None;
                    }
                    self.separator(index);
                    self.compact_value(source, document, ast, value, collapse)?;
                }
                self.text("]");
            }
            _ => return None,
        }
        Some(())
    }

    fn compact_value(
        &mut self,
        source: &SourceBuffer,
        document: &Document,
        ast: &YamlDocumentAst,
        id: YamlNodeId,
        collapse: Collapse,
    ) -> Option<()> {
        if !yaml_node_is_block_collection(ast, id) {
            return self.element(source, document, ast, id);
        }
        // Opener repair can admit values that ordinary compaction rejects.
        // Only the automatic policy can reuse a nested block's cached width.
        if let Self::Measure(width) = self
            && collapse == Collapse::Automatic
        {
            **width += Inline::Compact.width(source, document, ast, id)?;
            return Some(());
        }
        self.compact(source, document, ast, ast.node(id), collapse)
    }
}
