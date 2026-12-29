//! Write inline and expanded flow collections at their planned positions.

use super::block_scalar::line_ending_or_default;
use super::emit::{YamlEmitContext, emit_inline_comment, emit_spaces};
use super::inline::{Inline, InlineOutput, flow_key_separator};
use super::policy::flow_trailing_comment;
use super::scalar::{ScalarBlockLayout, ScalarEnd};
use super::syntax::line_ending_for_span;
use crate::core::document::FormatOptions;
use crate::core::source::SourceBuffer;
use crate::core::yaml_model::{
    YamlAstKind, YamlDocumentAst, YamlEmitPlan, YamlNodeId, YamlRenderedKind, YamlScalarStyle,
};
use memchr::memchr;

pub(super) fn emit_yaml_flow_collection(
    out: &mut String,
    context: YamlEmitContext<'_>,
    id: YamlNodeId,
) {
    let YamlEmitContext {
        source,
        document,
        ast,
        options,
        ..
    } = context;
    let node = ast.node(id);
    match &node.emit {
        YamlEmitPlan::Rendered(YamlRenderedKind::BlockFlowCollection) => {
            emit_yaml_flow_collection_block_into(
                out,
                context,
                id,
                line_ending_or_default(source, node.span, options),
                None,
            );
            return;
        }
        YamlEmitPlan::Rendered(YamlRenderedKind::FlowCollection) => {
            Inline::Block
                .emit(out, source, document, ast, id)
                .expect("planned inline YAML collection should render during emission");
        }
        _ => unreachable!("retained flow collections are copied with their source entry"),
    }
    emit_inline_comment(out, source, flow_trailing_comment(&node.kind));
    out.push_str(line_ending_for_span(source, node.span));
}

pub(super) fn emit_yaml_flow_collection_block_into(
    out: &mut String,
    context: YamlEmitContext<'_>,
    id: YamlNodeId,
    newline: &str,
    first_line_prefix: Option<&str>,
) {
    // Closing delimiters disappear. Only the last child can absorb trivia
    // after the original collection, even through nested expansions.
    let end = ScalarEnd::Source(context.ast.node(id).span.end());
    Expansion { context, newline }.collection(out, id, first_line_prefix, end);
}

struct Expansion<'a> {
    context: YamlEmitContext<'a>,
    newline: &'a str,
}

#[derive(Clone, Copy)]
enum Entry {
    Item,
    Pair,
}

impl Expansion<'_> {
    fn collection(
        &self,
        out: &mut String,
        id: YamlNodeId,
        mut prefix: Option<&str>,
        end: ScalarEnd,
    ) {
        let YamlEmitContext {
            source,
            document,
            ast,
            ..
        } = self.context;
        let node = ast.node(id);
        let indent = node.block_indent();
        let child_end = |index, len| {
            if index + 1 == len {
                end
            } else {
                ScalarEnd::NextEntry
            }
        };
        match &node.kind {
            YamlAstKind::FlowSequence(sequence) => {
                for (index, value) in sequence.entries.iter().enumerate() {
                    emit_yaml_flow_block_line_prefix(out, indent, &mut prefix);
                    out.push('-');
                    self.value(
                        out,
                        Entry::Item,
                        *value,
                        child_end(index, sequence.entries.len()),
                    );
                }
            }
            YamlAstKind::FlowMapping(mapping) => {
                for (index, pair) in mapping.pairs.iter().enumerate() {
                    emit_yaml_flow_block_line_prefix(out, indent, &mut prefix);
                    InlineOutput::Write(out)
                        .expanded_key(source, document, ast, mapping, pair, indent)
                        .expect("planned block key should render");
                    out.push_str(flow_key_separator(ast.node(pair.key)));
                    if let Some(value) = pair.value {
                        self.value(
                            out,
                            Entry::Pair,
                            value,
                            child_end(index, mapping.pairs.len()),
                        );
                    } else {
                        out.push_str(self.newline);
                    }
                }
            }
            _ => unreachable!("only flow collections expand"),
        }
    }

    fn value(&self, out: &mut String, entry: Entry, id: YamlNodeId, end: ScalarEnd) {
        let YamlEmitContext {
            source,
            document,
            ast,
            options,
            ..
        } = self.context;
        let child = ast.node(id);
        if matches!(
            child.emit,
            YamlEmitPlan::Rendered(YamlRenderedKind::BlockFlowCollection)
        ) {
            let prefix = if matches!(entry, Entry::Item)
                && matches!(child.kind, YamlAstKind::FlowMapping(_))
            {
                Some(" ")
            } else {
                out.push_str(self.newline);
                None
            };
            self.collection(out, id, prefix, end);
            return;
        }
        out.push(' ');
        if let Some(rendered) = render_yaml_flow_block_scalar(
            source,
            ast,
            id,
            child.block_indent(),
            self.newline,
            options,
            end,
        ) {
            out.push_str(&rendered);
            return;
        }
        // The column follows a block marker. Only children that retain
        // their own brackets or braces switch back to flow quoting.
        Inline::Block
            .emit(out, source, document, ast, id)
            .expect("planned block entry should render");
        out.push_str(self.newline);
    }
}

fn render_yaml_flow_block_scalar(
    source: &SourceBuffer,
    ast: &YamlDocumentAst,
    id: YamlNodeId,
    body_indent: usize,
    newline: &str,
    options: FormatOptions,
    scalar_end: ScalarEnd,
) -> Option<String> {
    let node = ast.node(id);
    let YamlAstKind::Scalar(scalar) = &node.kind else {
        return None;
    };
    if !matches!(node.emit, YamlEmitPlan::Rendered(YamlRenderedKind::Scalar)) {
        return None;
    }
    let raw = source.slice(scalar.value).trim_ascii();
    let literal_candidate = match scalar.style {
        YamlScalarStyle::DoubleQuoted => memchr(b'\\', raw.as_bytes()).is_some(),
        YamlScalarStyle::SingleQuoted => raw.contains("''") && raw.contains(['"', '\\']),
        YamlScalarStyle::Plain | YamlScalarStyle::LiteralBlock | YamlScalarStyle::FoldedBlock => {
            false
        }
    };
    // Wrapping only breaks at decoded ASCII spaces. Avoid decoding a flow
    // leaf that cannot use either block style.
    let folded_candidate = raw.contains(' ')
        || scalar.style == YamlScalarStyle::DoubleQuoted
            && (raw.contains("\\x20") || raw.contains("\\u0020") || raw.contains("\\U00000020"));
    if !literal_candidate && !folded_candidate {
        return None;
    }
    ScalarBlockLayout {
        body_indent,
        newline,
        final_newline: true,
        end: scalar_end,
    }
    .render(source, scalar, options)
}

fn emit_yaml_flow_block_line_prefix(
    out: &mut String,
    indent: usize,
    first_line_prefix: &mut Option<&str>,
) {
    if let Some(prefix) = first_line_prefix.take() {
        out.push_str(prefix);
    } else {
        emit_spaces(out, indent);
    }
}
