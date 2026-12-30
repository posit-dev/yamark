//! YAML directive scope, trivia, and propagation into nested Markdown.

use super::YamlParser;
use super::parse::{HeaderDirective, config_for_directive_state};
use super::syntax::{
    document_marker, document_marker_line_info, standard_yaml_directive, tab_in_indentation,
    yaml_error_at,
};
use crate::config::Config;
use crate::core::directives::{
    Directive, DirectiveDelta, directive_delta_affects_markdown, file_scope_delta,
    parse_yaml_hash_directive,
};
use crate::core::document::{Document, FormatOptions};
use crate::core::source::{SourceBuffer, SourceSpan, Span};
use crate::core::yaml_model::{YamlAstKind, YamlAstNode, YamlNodeId, YamlTrivia, YamlTriviaKind};
use crate::diagnostic::Result;
use crate::plugins::PluginRegistry;

pub(super) struct FileDirective {
    byte: usize,
    delta: DirectiveDelta,
    earlier_nodes: Vec<YamlNodeId>,
}

impl<'src, 'cfg> YamlParser<'src, 'cfg> {
    pub(super) fn take_leading_trivia(&mut self) -> Result<Vec<YamlTrivia>> {
        let mut trivia = std::mem::take(&mut self.held_trivia);
        while self.line < self.end {
            let line = self.source.lines[self.line];
            let text = self.source.line_text(self.line);
            if tab_in_indentation(text).is_some() {
                break;
            }
            let kind = if text.trim_ascii().is_empty() {
                Some(YamlTriviaKind::Blank)
            } else if let Some(marker) = document_marker_line_info(text) {
                if let Some(content_start) = marker.inline_content_start {
                    let marker_span =
                        Span::new(line.full.start(), line.text.start() + content_start);
                    if trivia.last().is_some_and(|trivia| {
                        trivia.kind == YamlTriviaKind::DocumentMarker
                            && trivia.span.span() == marker_span
                    }) {
                        break;
                    }
                    trivia.push(YamlTrivia {
                        kind: YamlTriviaKind::DocumentMarker,
                        span: SourceSpan::new(marker_span),
                    });
                    break;
                }
                Some(YamlTriviaKind::DocumentMarker)
            } else if standard_yaml_directive(text) {
                Some(YamlTriviaKind::Directive)
            } else if let Some(directive) = parse_yaml_hash_directive(text).map_err(|message| {
                yaml_error_at(
                    self.source,
                    line.text.start() + text.find('#').unwrap_or(0),
                    message,
                )
            })? {
                let directive = self.infer_yaml_template_directive_scope(directive, self.line)?;
                self.apply_yaml_directive(
                    directive,
                    line.text.start() + text.find('#').unwrap_or(0),
                )?;
                Some(YamlTriviaKind::Directive)
            } else if text.trim_ascii_start().starts_with('#') {
                Some(YamlTriviaKind::Comment)
            } else {
                None
            };
            let Some(kind) = kind else {
                break;
            };
            trivia.push(YamlTrivia {
                kind,
                span: SourceSpan::new(line.full.into()),
            });
            self.line += 1;
        }
        Ok(trivia)
    }

    fn infer_yaml_template_directive_scope(
        &self,
        directive: Directive,
        line: usize,
    ) -> Result<Directive> {
        let Directive::Template { scope, delimiter } = directive else {
            return Ok(directive);
        };
        if scope != crate::core::directives::Scope::Next
            || self.source.line_text(line).contains("scope=")
        {
            return Ok(Directive::Template { scope, delimiter });
        }
        if self.yaml_template_has_immediate_target(line) {
            return Ok(Directive::Template { scope, delimiter });
        }
        if self.yaml_directive_is_isolated(line) {
            return Ok(Directive::Template {
                scope: crate::core::directives::Scope::FromHere,
                delimiter,
            });
        }
        Err(yaml_error_at(
            self.source,
            self.source.lines[line].text.start()
                + self.source.line_text(line).find('#').unwrap_or(0),
            "fmt: template.delimiters needs explicit scope",
        ))
    }

    fn yaml_template_has_immediate_target(&self, line: usize) -> bool {
        let Some(next) = line.checked_add(1).filter(|next| *next < self.end) else {
            return false;
        };
        let text = self.source.line_text(next);
        !(text.trim_ascii().is_empty()
            || text.trim_ascii_start().starts_with('#')
            || document_marker(text)
            || standard_yaml_directive(text))
    }

    fn yaml_directive_is_isolated(&self, line: usize) -> bool {
        let before_blank =
            line == self.start || self.source.line_text(line - 1).trim_ascii().is_empty();
        let after_blank =
            line + 1 >= self.end || self.source.line_text(line + 1).trim_ascii().is_empty();
        before_blank && after_blank
    }

    pub(super) fn apply_same_line_yaml_directive(
        &mut self,
        prefix: &str,
        comment: Option<Span>,
    ) -> Result<Option<HeaderDirective>> {
        let Some((comment, directive)) = self.parse_same_line_yaml_directive(comment)? else {
            return Ok(None);
        };
        let header = match directive {
            Directive::Table { compact } => HeaderDirective::Table {
                byte: comment.start,
                compact,
            },
            // Only a table may target the empty child in `- rows: # fmt: ...`.
            _ if !prefix.trim_ascii().is_empty() => return Err(self.misplaced_directive(comment)),
            _ => HeaderDirective::Other,
        };
        self.apply_yaml_directive(directive, comment.start)?;
        Ok(Some(header))
    }

    pub(super) fn reject_same_line_yaml_directive(&self, comment: Option<Span>) -> Result<()> {
        let Some((comment, _)) = self.parse_same_line_yaml_directive(comment)? else {
            return Ok(());
        };
        Err(self.misplaced_directive(comment))
    }

    fn misplaced_directive(&self, comment: Span) -> crate::diagnostic::YamarkError {
        yaml_error_at(
            self.source,
            comment.start,
            "fmt directive is not supported in this position",
        )
    }

    fn parse_same_line_yaml_directive(
        &self,
        comment: Option<Span>,
    ) -> Result<Option<(Span, Directive)>> {
        let Some(comment) = comment else {
            return Ok(None);
        };
        let text = self.source.slice(comment);
        let directive = parse_yaml_hash_directive(text)
            .map_err(|message| yaml_error_at(self.source, comment.start, message))?;
        Ok(directive.map(|directive| (comment, directive)))
    }

    fn apply_yaml_directive(&mut self, directive: Directive, byte: usize) -> Result<()> {
        if let Directive::Embedded { name } = &directive
            && !PluginRegistry::is_known_formatter(self.config, name)
        {
            return Err(yaml_error_at(
                self.source,
                byte,
                format!("unknown embedded formatter: {name}"),
            ));
        }
        let delta = file_scope_delta(&directive);
        self.engine
            .apply_yaml_directive(&mut self.doc, directive)
            .map_err(|message| yaml_error_at(self.source, byte, message))?;
        if self.doc.skip_file {
            // Stop every open collection at the directive, whether it was
            // read in leading trivia or on an entry's marker line.
            self.end = self.source.line_at_byte(byte) + 1;
        }
        if let Some(delta) = delta {
            self.file_directives.push(FileDirective {
                byte,
                delta,
                earlier_nodes: Vec::new(),
            });
        }
        Ok(())
    }

    pub(super) fn apply_late_file_directives(&mut self) -> Result<()> {
        if self.file_directives.is_empty() {
            return Ok(());
        }
        // Each node already inherits the directives before it. Collections are
        // inserted after their children, so use the opening byte, not arena order.
        for (index, node) in self.ast.nodes.iter().enumerate() {
            let next = self
                .file_directives
                .partition_point(|rule| rule.byte <= node.span.start());
            if let Some(rule) = self.file_directives.get_mut(next) {
                rule.earlier_nodes.push(YamlNodeId::new(index));
            }
        }
        // Combine later rules in source order, patching each node and its
        // nested Markdown just once, even when many directives affect it.
        let mut later = DirectiveDelta::default();
        for mut rule in self.file_directives.drain(..).rev() {
            rule.delta.merge_from(later);
            later = rule.delta;
            for id in rule.earlier_nodes {
                patch_node(
                    self.source,
                    &mut self.doc,
                    self.ast.node_mut(id),
                    &later,
                    self.options,
                    self.config,
                    self.plan_emits,
                )?;
            }
        }
        Ok(())
    }

    pub(super) fn unread_trivia(&mut self, trivia: Vec<YamlTrivia>) {
        if trivia.is_empty() {
            return;
        }
        if self.held_trivia.is_empty() {
            self.held_trivia = trivia;
        } else {
            let mut merged = trivia;
            merged.append(&mut self.held_trivia);
            self.held_trivia = merged;
        }
    }
}

pub(super) fn patch_node(
    source: &SourceBuffer,
    doc: &mut Document,
    node: &mut YamlAstNode,
    delta: &DirectiveDelta,
    options: FormatOptions,
    config: &Config,
    plan_emits: bool,
) -> Result<()> {
    let mut state = doc.state(node.state).clone();
    delta.apply_to(&mut state);
    node.state = doc.states.intern(state);
    let YamlAstKind::Scalar(scalar) = &node.kind else {
        return Ok(());
    };
    let Some(nested) = scalar
        .nested
        .filter(|_| directive_delta_affects_markdown(delta))
    else {
        return Ok(());
    };
    let state = doc.states.get(node.state);
    let nested_config = config_for_directive_state(config, state);
    let nested_options = state.markdown_options(options);
    let nested = &mut doc.nested[nested as usize];
    if plan_emits {
        crate::core::markdown::apply_file_scope_delta_to_markdown_document(
            source,
            nested,
            delta,
            nested_options,
            &nested_config,
        )
    } else {
        crate::core::markdown::apply_file_scope_delta_to_markdown_document_for_concrete_validation(
            source,
            nested,
            delta,
            nested_options,
            &nested_config,
        )
    }
}
