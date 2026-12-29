//! Aligned flow-table measurement and emission.

use super::emit::{YamlEmitContext, YamlWriter, emit_spaces};
use super::inline::{Collapse, Inline, compact_mapping_pair};
use super::policy::flow_mapping_keeps_layout;
use super::syntax::line_ending_for_span;
use crate::core::document::Document;
use crate::core::source::{SourceBuffer, SourceSpan};
use crate::core::yaml_model::{
    YamlAstKind, YamlAstNode, YamlDocumentAst, YamlNodeId, YamlSequenceItem,
};

pub(super) fn flow_table_sequence_renderable(
    source: &SourceBuffer,
    document: &Document,
    ast: &YamlDocumentAst,
    items: &[YamlSequenceItem],
    compact_table: bool,
) -> Option<()> {
    for item in items {
        visit_row_fields(source, document, ast, item, compact_table, |_| {})?;
    }
    (!items.is_empty()).then_some(())
}

pub(super) fn emit_flow_table_sequence_into(
    writer: &mut YamlWriter,
    context: YamlEmitContext<'_>,
    node: &YamlAstNode,
    items: &[YamlSequenceItem],
    compact_table: bool,
) -> Option<()> {
    let YamlEmitContext {
        source,
        document,
        ast,
        ..
    } = context;
    let mut rows = Vec::with_capacity(items.len());
    let mut fields = Vec::new();
    // A directive can cover only a section of a sequence. Validate every
    // row before writing any output so an unsupported section stays intact.
    for item in items {
        let start = fields.len();
        visit_row_fields(source, document, ast, item, compact_table, |field| {
            fields.push(field)
        })?;
        let comment = item.trailing_comment.or_else(|| {
            let YamlAstKind::FlowMapping(mapping) = &ast.node(item.value?).kind else {
                return None;
            };
            mapping.trailing_comment
        });
        rows.push(FlowTableRow {
            item,
            fields: start..fields.len(),
            comment,
        });
    }
    for group in rows.chunk_by(|_, row| row.item.leading_trivia.is_empty()) {
        let leading = &group[0].item.leading_trivia;
        if *leading != node.leading_trivia {
            writer.emit_trivia(source, leading);
        }
        emit_flow_table_rows(
            &mut writer.text,
            context,
            group,
            &fields,
            node.block_indent(),
        );
    }
    Some(())
}

// Preflight only checks the row. The writer also collects each measured
// field for alignment. Both must accept the same keys and values.
fn visit_row_fields(
    source: &SourceBuffer,
    document: &Document,
    ast: &YamlDocumentAst,
    item: &YamlSequenceItem,
    compact_table: bool,
    mut field: impl FnMut(FlowTableField),
) -> Option<()> {
    let node = ast.node(item.value?);
    if node.must_preserve_source() {
        return None;
    }
    let mut visit = |key, value| {
        let width = Inline::Flow.width(source, document, ast, key)?
            + 2
            + Inline::Flow.width(source, document, ast, value)?;
        field(FlowTableField { key, value, width });
        Some(())
    };
    let count = match &node.kind {
        YamlAstKind::FlowMapping(mapping)
            if mapping.braced
                && mapping.tag.is_none()
                && mapping.anchor.is_none()
                && !flow_mapping_keeps_layout(source, ast, mapping) =>
        {
            for pair in &mapping.pairs {
                if matches!(ast.node(pair.key).kind, YamlAstKind::Alias(_)) {
                    return None;
                }
                visit(pair.key, pair.value?)?;
            }
            mapping.pairs.len()
        }
        YamlAstKind::Mapping(mapping)
            if compact_table && mapping.tag.is_none() && mapping.anchor.is_none() =>
        {
            for pair in &mapping.pairs {
                if pair.explicit {
                    return None;
                }
                let (key, value) = compact_mapping_pair(source, ast, pair, Collapse::Automatic)?;
                visit(key, value)?;
            }
            mapping.pairs.len()
        }
        _ => return None,
    };
    (count > 0).then_some(())
}

#[derive(Clone, Copy)]
struct FlowTableField {
    key: YamlNodeId,
    value: YamlNodeId,
    width: usize,
}

struct FlowTableRow<'a> {
    item: &'a YamlSequenceItem,
    fields: std::ops::Range<usize>,
    comment: Option<SourceSpan>,
}

fn emit_flow_table_rows(
    out: &mut String,
    context: YamlEmitContext<'_>,
    rows: &[FlowTableRow<'_>],
    fields: &[FlowTableField],
    indent: usize,
) {
    let YamlEmitContext {
        source,
        document,
        ast,
        ..
    } = context;
    let mut widths = Vec::new();
    let mut commented_fields = 0;
    for row in rows {
        let count = row.fields.len();
        if row.comment.is_some() {
            commented_fields = commented_fields.max(count);
        }
        widths.resize(widths.len().max(count), 0);
        for (width, field) in widths.iter_mut().zip(&fields[row.fields.clone()]) {
            *width = (*width).max(field.width);
        }
    }
    // All commented rows pad the final field. Count two separator columns
    // per field, including the closing brace and space before a comment.
    let comment_column: usize = widths[..commented_fields]
        .iter()
        .map(|width| width + 2)
        .sum();
    for row in rows {
        emit_spaces(out, indent);
        out.push_str("- {");
        let mut column = 0;
        let cells = &fields[row.fields.clone()];
        for (index, field) in cells.iter().enumerate() {
            Inline::Flow
                .emit(out, source, document, ast, field.key)
                .expect("measured YAML table key");
            out.push_str(": ");
            Inline::Flow
                .emit(out, source, document, ast, field.value)
                .expect("measured YAML table value");

            let last = index + 1 == cells.len();
            if !last {
                out.push(',');
            }
            if !last || commented_fields != 0 {
                emit_spaces(out, widths[index] - field.width + usize::from(!last));
                column += widths[index] + 2;
            }
        }
        out.push('}');
        if let Some(comment) = row.comment {
            emit_spaces(out, comment_column - column + 1);
            out.push_str(source.slice(comment).trim_ascii_end());
        }
        out.push_str(line_ending_for_span(source, row.item.line));
    }
}
