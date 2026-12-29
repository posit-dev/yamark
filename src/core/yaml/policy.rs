//! YAML preservation and rewrite eligibility. These decisions depend on
//! the parsed source and directive state, independently of output columns.

use crate::config::Config;
use crate::core::directives::{StateId, TemplateDelimiter};
use crate::core::document::Document;
use crate::core::source::{SourceBuffer, SourceSpan};
use crate::core::yaml_model::{
    YamlAstKind, YamlAstNode, YamlDocumentAst, YamlFlowMapping, YamlScalar, YamlScalarStyle,
};
use crate::core::yaml_scan::tokens::{Token, TokenKind};
use crate::core::yaml_scan::{
    YamlIndicatorKind as Indicator, YamlPropertyTokenKind as Property,
    YamlScalarTokenKind as Scalar,
};
use std::cell::RefCell;

pub(super) fn name_has_punctuation(token: &str) -> bool {
    token[1..].chars().any(|ch| !ch.is_alphanumeric())
}

// Record a boundary on the enclosing collection while the parser has
// the token in hand. A literal hash or colon in scalar text is irrelevant.
pub(super) fn flow_token_requires_source(collection: &str, multiline: bool, token: &Token) -> bool {
    let text = &collection[token.span.start..token.span.end];
    match token.kind {
        TokenKind::Property(Property::Anchor | Property::Alias) => name_has_punctuation(text),
        // Keep physical breaks in quoted scalars, and separated pair
        // indicators in multiline collections, on their original lines.
        TokenKind::Scalar(Scalar::SingleQuoted | Scalar::DoubleQuoted) => {
            text.contains(['\r', '\n'])
        }
        TokenKind::Indicator(Indicator::MappingValue) => {
            multiline && collection.as_bytes()[token.span.start - 1].is_ascii_whitespace()
        }
        _ => false,
    }
}

/// Conservative template-presence facts shared by recognition and planning.
/// State IDs refer to interned states, so reusing a fact does not depend on an
/// emission plan. The cache stays with the same source and base configuration.
pub(super) struct YamlTemplatePresence {
    default_openers_present: bool,
    by_state: RefCell<Vec<Option<bool>>>,
}

impl YamlTemplatePresence {
    pub(super) fn new(source: &SourceBuffer, config: &Config) -> Self {
        Self {
            default_openers_present: source_contains_any_template_opener(
                source.as_str(),
                &config.template_delimiters,
            ),
            by_state: RefCell::new(Vec::new()),
        }
    }

    pub(super) fn spans_possible_for_state(
        &self,
        doc: &Document,
        config: &Config,
        state: StateId,
    ) -> bool {
        if self.default_openers_present {
            return true;
        }
        let mut cache = self.by_state.borrow_mut();
        let state = state.index();
        if state >= cache.len() {
            cache.resize(state + 1, None);
        }
        if let Some(template_spans_possible) = cache[state] {
            return template_spans_possible;
        }
        let template_spans_possible =
            doc.state(StateId::new(state)).template_delimiters != config.template_delimiters;
        cache[state] = Some(template_spans_possible);
        template_spans_possible
    }
}

fn preserves_yaml_template_span(source: &str, delimiters: &[TemplateDelimiter]) -> bool {
    delimiters.iter().any(|delimiter| {
        if delimiter.open.is_empty() || delimiter.close.is_empty() {
            return false;
        }
        let Some(open) = source.find(&delimiter.open) else {
            return false;
        };
        source[open + delimiter.open.len()..].contains(&delimiter.close)
    })
}

pub(super) fn yaml_scalar_is_markdown_target(
    source: &SourceBuffer,
    document: &Document,
    scalar: &YamlScalar,
    node: &YamlAstNode,
) -> bool {
    document.state(node.state).markdown_target
        || scalar
            .tag
            .is_some_and(|tag| yaml_tag_is_markdown(source.slice(tag)))
}

pub(super) fn yaml_tag_is_markdown(tag: &str) -> bool {
    matches!(tag, "!markdown" | "!md")
}

pub(super) fn flow_mapping_keeps_layout(
    source: &SourceBuffer,
    ast: &YamlDocumentAst,
    mapping: &YamlFlowMapping,
) -> bool {
    if !mapping.braced {
        // Keep a line break inside a shorthand pair in its original context.
        return source
            .slice(mapping.value)
            .trim_ascii()
            .contains(['\r', '\n']);
    }
    // Inline output and block expansion both put a value beside its key.
    // A break after the colon needs the same protection as one inside the value.
    mapping.has_inner_trivia
        || mapping.pairs.iter().any(|pair| {
            if pair.explicit {
                return true;
            }
            let Some(YamlAstKind::Scalar(scalar)) = pair.value.map(|value| &ast.node(value).kind)
            else {
                return false;
            };
            scalar.style == YamlScalarStyle::Plain
                && !scalar.value.is_empty()
                && source.as_str()[ast.node(pair.key).span.end()..scalar.value.start()]
                    .contains(['\r', '\n'])
        })
}

pub(super) fn flow_trailing_comment(kind: &YamlAstKind) -> Option<SourceSpan> {
    match kind {
        YamlAstKind::FlowSequence(sequence) => sequence.trailing_comment,
        YamlAstKind::FlowMapping(mapping) => mapping.trailing_comment,
        _ => None,
    }
}

pub(super) fn source_policy_requires_preservation(
    source: &SourceBuffer,
    document: &Document,
    node: &YamlAstNode,
    template_spans_possible: bool,
) -> bool {
    // Keep YamlPlanRefresh::for_delta in sync when adding state dependencies;
    // layout-only refreshes retain this predicate's cached answer.
    if node.requires_parent_entry_preservation() {
        return true;
    }
    let state = document.state(node.state);
    state.preserve
        || (template_spans_possible && yaml_node_preserves_own_template_span(&node.kind) && {
            let text = source.slice(node.span);
            source_may_contain_template_span(text, &state.template_delimiters)
                && preserves_yaml_template_span(text, &state.template_delimiters)
        })
        || matches!(
            &node.kind,
            YamlAstKind::Scalar(scalar)
                if scalar.value.is_empty()
                    && scalar.has_properties()
                    && !yaml_scalar_is_markdown_target(source, document, scalar, node)
        )
}

fn yaml_node_preserves_own_template_span(kind: &YamlAstKind) -> bool {
    matches!(
        kind,
        YamlAstKind::Scalar(_)
            | YamlAstKind::FlowSequence(_)
            | YamlAstKind::FlowMapping(_)
            | YamlAstKind::Opaque(_)
    )
}

fn source_contains_any_template_opener(source: &str, delimiters: &[TemplateDelimiter]) -> bool {
    delimiters.iter().any(|delimiter| {
        !delimiter.open.is_empty()
            && !delimiter.close.is_empty()
            && source.contains(&delimiter.open)
    })
}

fn source_may_contain_template_span(source: &str, delimiters: &[TemplateDelimiter]) -> bool {
    let source = source.as_bytes();
    delimiters.iter().enumerate().any(|(index, delimiter)| {
        let Some(first) = delimiter.open.as_bytes().first() else {
            return false;
        };
        if delimiters[..index]
            .iter()
            .any(|prior| prior.open.as_bytes().first() == Some(first))
        {
            return false;
        }
        source.contains(first)
    })
}

/// A core collection tag is redundant when the spelling already implies
/// its type. All other tags and anchors have to survive a change of style.
pub(super) struct CollectionProperties {
    pub(super) tag: Option<SourceSpan>,
    pub(super) anchor: Option<SourceSpan>,
}

impl CollectionProperties {
    pub(super) fn for_node(source: &SourceBuffer, node: &YamlAstNode) -> Self {
        let (tag, anchor, implied) = match &node.kind {
            YamlAstKind::Mapping(m) => (m.tag, m.anchor, "!!map"),
            YamlAstKind::FlowMapping(m) => (m.tag, m.anchor, "!!map"),
            YamlAstKind::Sequence(s) => (s.tag, s.anchor, "!!seq"),
            YamlAstKind::FlowSequence(s) => (s.tag, s.anchor, "!!seq"),
            _ => unreachable!("expected a YAML collection"),
        };
        Self {
            tag: tag.filter(|tag| source.slice(*tag) != implied),
            anchor,
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.tag.is_none() && self.anchor.is_none()
    }
}
