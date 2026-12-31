//! Fenced code recognition, language selection, and header normalization.

use crate::config::Config;
use crate::core::directives::{DirectiveState, parse_yaml_hash_directive};
use crate::core::document::{CodeFenceSafety, Document, FileKind, FormatOptions, MarkdownWrap};
use crate::core::lines::text_lines;
use crate::core::source::{SourceBuffer, Span};
use crate::core::yaml_equivalence::YamlValidation;
use crate::core::yaml_model::{YamlAstKind, YamlScalarStyle};

#[derive(Debug, Clone, Copy)]
pub(super) struct Fence {
    pub(super) marker: u8,
    pub(super) len: usize,
}

impl Fence {
    pub(super) fn safety(self) -> CodeFenceSafety {
        CodeFenceSafety {
            marker: self.marker as char,
            min_len: self.len,
        }
    }
}

pub(super) fn code_fence_at(text: &str) -> Option<Fence> {
    let bytes = text.as_bytes();
    let indent = bytes.iter().take_while(|byte| **byte == b' ').count();
    if indent > 3 || indent >= bytes.len() || !matches!(bytes[indent], b'`' | b'~') {
        return None;
    }
    let marker = bytes[indent];
    let mut len = 0usize;
    while indent + len < bytes.len() && bytes[indent + len] == marker {
        len += 1;
    }
    (len >= 3).then_some(Fence { marker, len })
}

pub(super) fn backtick_fence_has_trailing_info(text: &str, fence: Fence) -> bool {
    if fence.marker != b'`' {
        return false;
    }
    let info = text.trim_start_matches(' ')[fence.len..].trim_matches([' ', '\t']);
    // MyST code cells are an existing executable-fence dialect. Pandoc also
    // permits one attribute block after an optional bare language token.
    if info.starts_with("{code-cell}") {
        return false;
    }
    let attributes = if info.starts_with('{') {
        info
    } else {
        let Some(separator) = info.bytes().position(|byte| matches!(byte, b' ' | b'\t')) else {
            return false;
        };
        let rest = info[separator..].trim_start_matches([' ', '\t']);
        if !rest.starts_with('{') {
            return true;
        }
        rest
    };

    // Find the end of the attribute block once, ignoring quoted values.
    // This only classifies trailing info; attribute-token validation and
    // inline-code closing rules remain outside the fence formatter's scope.
    let mut quote = None;
    let mut escaped = false;
    for (index, byte) in attributes.bytes().enumerate().skip(1) {
        if escaped {
            escaped = false;
        } else if byte == b'\\' {
            escaped = true;
        } else if quote == Some(byte) {
            quote = None;
        } else if quote.is_none() {
            if matches!(byte, b'\'' | b'"') && attributes.as_bytes()[index - 1] == b'=' {
                quote = Some(byte);
            } else if byte == b'}' {
                return !attributes[index + 1..].trim_matches([' ', '\t']).is_empty();
            }
        }
    }
    false
}

pub(super) fn find_code_fence_closing(
    source: &SourceBuffer,
    i: usize,
    end: usize,
    fence: Fence,
) -> Option<usize> {
    find_code_fence_closing_at_indent(source, i, end, fence, 0)
}

pub(super) fn find_code_fence_closing_at_indent(
    source: &SourceBuffer,
    mut i: usize,
    end: usize,
    fence: Fence,
    indent: usize,
) -> Option<usize> {
    while i < end {
        let text = source.line_text(i);
        if text.bytes().take_while(|byte| *byte == b' ').count() >= indent
            && let Some(candidate) = code_fence_at(&text[indent..])
        {
            let rest = &text.trim_start()[candidate.len..];
            if candidate.marker == fence.marker
                && candidate.len >= fence.len
                && rest.trim().is_empty()
            {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

pub(super) fn code_fence_language(text: &str) -> Option<String> {
    code_fence_info(text).and_then(code_fence_language_from_info)
}

// In {yaml,echo=FALSE} the language and first option share a token.
// Read the language before a quoted option can be mistaken for a class.
pub(super) fn compact_quarto_language(text: &str) -> Option<String> {
    let inner = braced_code_fence_inner(code_fence_info(text)?)?;
    let (name, options) = inner.trim_start().split_once(',')?;
    if name.contains(char::is_whitespace)
        || options.is_empty()
        || options.starts_with(char::is_whitespace)
    {
        return None;
    }
    let language = code_fence_language_token(name)?;
    // An attached label alone also makes a YAML header compact.
    (options.contains('=') || matches!(language.as_str(), "yaml" | "yml")).then_some(language)
}

// knitr can override the header language in either set of options.
// A quoted key can use escapes, e.g. "\u0065ngine". Leave ambiguous
// chunks intact instead of evaluating R expressions or decoding YAML.
pub(super) fn may_override_engine(opening: &str, body: &str) -> bool {
    let (preamble, _) = crate::core::emit::split_renderer_preamble(body);
    [opening, preamble]
        .iter()
        .any(|text| text.contains("engine") || text.contains('\\'))
}

pub(super) fn code_fence_info(text: &str) -> Option<&str> {
    let fence = code_fence_at(text)?;
    Some(text.trim_start()[fence.len..].trim())
}

fn code_fence_language_from_info(info: &str) -> Option<String> {
    let info = info.trim();
    if info.is_empty() || braced_code_fence_raw_format(info) {
        return None;
    }
    if let Some(language) = code_cell_language_from_info(info) {
        return Some(language);
    }
    if let Some(inner) = braced_code_fence_inner(info) {
        return pandoc_attribute_language(inner);
    }
    let first = info.split_whitespace().next()?;
    code_fence_language_token(first)
}

fn code_cell_language_from_info(info: &str) -> Option<String> {
    let rest = info.strip_prefix("{code-cell}")?.trim_start();
    code_fence_language_token(rest.split_whitespace().next()?)
}

fn pandoc_attribute_language(inner: &str) -> Option<String> {
    let mut bare_language = None::<String>;
    for token in inner.split_whitespace() {
        if token.starts_with('#') || token.contains('=') {
            continue;
        }
        if let Some(language) = token.strip_prefix('.').and_then(code_fence_language_token) {
            return Some(language);
        }
        if bare_language.is_none() {
            bare_language = code_fence_language_token(token);
        }
    }
    bare_language
}

fn code_fence_language_token(token: &str) -> Option<String> {
    let token = token
        .trim_start_matches('.')
        .split([',', '}'])
        .next()
        .unwrap_or(token);
    if token.is_empty() || token.starts_with('#') || token.contains('=') {
        return None;
    }
    let language = match token.to_ascii_lowercase().as_str() {
        "ipython3" => "python".to_owned(),
        other => other.to_owned(),
    };
    Some(language)
}

pub(super) fn code_fence_raw_format(text: &str) -> bool {
    code_fence_info(text).is_some_and(braced_code_fence_raw_format)
}

fn braced_code_fence_raw_format(info: &str) -> bool {
    let Some(inner) = braced_code_fence_inner(info) else {
        return false;
    };
    let Some(format) = inner.trim().strip_prefix('=') else {
        return false;
    };
    !format.is_empty()
        && format
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
}

pub(super) fn code_fence_is_code_cell(text: &str) -> bool {
    code_fence_info(text).is_some_and(|info| info.trim().starts_with("{code-cell}"))
}

pub(super) fn code_fence_code_cell_without_language(text: &str) -> bool {
    code_fence_info(text).is_some_and(|info| {
        let info = info.trim();
        info == "{code-cell}"
            || info
                .strip_prefix("{code-cell}")
                .is_some_and(|rest| rest.trim().is_empty())
    })
}

pub(super) fn code_fence_language_supported_opaque(language: &str) -> bool {
    matches!(
        language,
        "bash"
            | "sh"
            | "shell"
            | "zsh"
            | "ojs"
            | "text"
            | "console"
            | "rust"
            | "toml"
            | "lua"
            | "mermaid"
            | "ini"
            | "julia"
            | "sql"
            | "java"
            | "c"
            | "tex"
            | "latex"
            | "output"
            | "powershell"
            | "cmd"
    )
}

pub(super) fn code_cell_formatter_body(
    source: &SourceBuffer,
    mut line: usize,
    closing: usize,
) -> Option<Span> {
    while line < closing && source.line_text(line).trim_start().starts_with(':') {
        line += 1;
    }
    Some(Span::new(
        source.lines.get(line)?.full.start(),
        source.lines[closing].full.start(),
    ))
}

pub(super) fn normalized_code_fence_opening(
    line: &str,
    supported_language_behavior: bool,
    options: FormatOptions,
) -> Option<String> {
    let (body, newline) = split_line_ending(line);
    let fence = code_fence_at(body)?;
    let indent = body.bytes().take_while(|byte| *byte == b' ').count();
    let marker_end = indent + fence.len;
    let after_marker = &body[marker_end..];
    let info = after_marker.trim();
    if info.is_empty() {
        return None;
    }
    let promote_quarto_options = supported_language_behavior
        && !matches!(options.markdown_wrap, MarkdownWrap::None)
        && body.chars().count() > options.markdown_wrap.column_width().unwrap_or(72);
    let normalized_info = normalize_code_fence_info(
        info,
        newline,
        supported_language_behavior,
        promote_quarto_options,
    )
    .or_else(|| {
        // Even moving an intact attribute list can change the width
        // of a tab in a quoted or escaped value.
        (after_marker.starts_with(char::is_whitespace)
            && !info.contains('\t')
            && braced_code_fence_info_supported(info))
        .then(|| info.to_owned())
    })?;
    let separator = if normalized_info.starts_with('{') {
        ""
    } else if after_marker.starts_with(char::is_whitespace) {
        " "
    } else {
        ""
    };
    let normalized = format!(
        "{}{}{}{}{}",
        &body[..indent],
        &body[indent..marker_end],
        separator,
        normalized_info,
        newline
    );
    (normalized != line).then_some(normalized)
}

fn braced_code_fence_info_starts_with_language(info: &str) -> bool {
    let Some(inner) = braced_code_fence_inner(info) else {
        return false;
    };
    let Some(first) = inner.split_whitespace().next() else {
        return false;
    };
    let first = first.trim_start_matches('.');
    !first.is_empty() && !first.starts_with('#') && !first.contains('=')
}

fn braced_code_fence_info_supported(info: &str) -> bool {
    braced_code_fence_raw_format(info)
        || braced_code_fence_info_starts_with_language(info)
        || code_fence_language_from_info(info).is_some()
}

fn braced_code_fence_inner(info: &str) -> Option<&str> {
    info.strip_prefix('{')
        .and_then(|value| value.strip_suffix('}'))
}

pub(super) fn quarto_option_language(text: &str) -> Option<String> {
    let inner = braced_code_fence_inner(code_fence_info(text)?)?;
    let first = inner.split_whitespace().next()?;
    if !first.starts_with(|c: char| c.is_ascii_alphabetic()) || code_fence_is_code_cell(text) {
        return None;
    }
    // A comma can immediately follow the engine name, as in `{r,echo=FALSE}`.
    code_fence_language_token(first).filter(|name| !matches!(name.as_str(), "yaml" | "yml"))
}

pub(crate) fn promoted_quarto_opening(opening: &str) -> Option<(&str, &str)> {
    let header = text_lines(opening).next()?.full;
    let options = &opening[header.len()..];
    (!options.is_empty()).then_some((header, options))
}

pub(super) fn simple_quarto_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

// A key and its value must already share one line. Moving a value up can
// change Quarto's YAML detection or a Markdown heading at the end of the prefix.
pub(crate) fn simple_quarto_options(source: &SourceBuffer, document: &Document) -> bool {
    let Some(ast) = document.yaml.as_ref() else {
        return false;
    };
    let [root] = ast.roots.as_slice() else {
        return false;
    };
    let Some(id) = root.node else { return false };
    let YamlAstKind::Mapping(mapping) = &ast.node(id).kind else {
        return false;
    };
    // YAML 1.1 readers also recognize NEL, LS and PS as line breaks.
    let scalar = |id| {
        let YamlAstKind::Scalar(value) = &ast.node(id).kind else {
            return false;
        };
        value.tag.is_none()
            && value.anchor.is_none()
            && matches!(
                value.style,
                YamlScalarStyle::Plain
                    | YamlScalarStyle::SingleQuoted
                    | YamlScalarStyle::DoubleQuoted
            )
            && !source
                .slice(value.value)
                .contains(['\r', '\n', '\u{85}', '\u{2028}', '\u{2029}'])
    };
    mapping.pairs.iter().all(|pair| {
        !pair.explicit
            && pair.source == pair.line
            && simple_quarto_name(source.slice(pair.key).trim())
            && pair.value.is_some_and(|id| match &ast.node(id).kind {
                YamlAstKind::FlowSequence(list) => {
                    list.tag.is_none()
                        && list.anchor.is_none()
                        && list.entries.iter().copied().all(scalar)
                }
                _ => scalar(id),
            })
    })
}

/// Keep the option region separate from the code or Markdown that follows.
/// A strict knitr reader needs the space after `#|` even on empty YAML lines.
pub(super) fn format_quarto_options(
    input: &str,
    chunk: &super::QuartoOptions,
    mut options: FormatOptions,
    state: &DirectiveState,
) -> Option<String> {
    let indent = &input[..input.len() - input.trim_start_matches(' ').len()];
    let prefix = format!("{indent}#| ");
    // knitr selects YAML or R expressions based on the first line alone.
    let (key, value) = text_lines(input)
        .next()?
        .body
        .strip_prefix(&prefix)?
        .split_once(':')?;
    if !simple_quarto_name(key) || !(value.is_empty() || value.starts_with(char::is_whitespace)) {
        return None;
    }
    let mut yaml = String::new();
    for line in text_lines(input) {
        let content = line.full.strip_prefix(&prefix)?;
        if parse_yaml_hash_directive(content).ok()?.is_some() {
            return None;
        }
        yaml.push_str(content);
    }
    options.line_width = options.line_width.saturating_sub(prefix.len()).max(1);
    options.skip_embedded_formatters = true;
    // The option mapping can follow keys promoted from the opening fence.
    // A compact root mapping cannot be appended to those block entries.
    options.yaml_compact = false;
    let validation = if chunk.knitr {
        YamlValidation::QuartoKnitr
    } else {
        // Jupyter joins newline-terminated lines with extra newlines, so
        // folding a caption can introduce line breaks into its value.
        options.prose_width = usize::MAX;
        YamlValidation::Quarto
    };
    let config = Config {
        template_delimiters: state.template_delimiters.clone(),
        ..Default::default()
    };
    // A fence can contain comments that aren't valid YAML. Only use a rewrite
    // if the YAML formatter can verify it independently of the enclosing file.
    let formatted = crate::core::parser::format_source_report_with_policy(
        FileKind::Yaml,
        yaml,
        options,
        &config,
        &crate::plugins::PluginRegistry::default(),
        false,
        Some(validation),
    )
    .ok()?;
    if !formatted.changed {
        return None;
    }
    // Only knitr prose may gain lines. Keep the authored line boundaries
    // (including mixed line endings) in other chunks.
    if !chunk.knitr
        && !text_lines(input)
            .map(|line| line.newline)
            .eq(text_lines(&formatted.output).map(|line| line.newline))
    {
        return None;
    }
    let mut output = String::new();
    for line in text_lines(&formatted.output) {
        // Spacing and prose folding can turn ordinary text into a directive.
        if quarto_skip_line(line.body) {
            return None;
        }
        output.push_str(&prefix);
        output.push_str(line.full);
    }
    Some(output)
}

fn normalize_code_fence_info(
    info: &str,
    newline: &str,
    normalize_generic_info: bool,
    promote_quarto_options: bool,
) -> Option<String> {
    // Only split simple attribute lists on whitespace. Quotes and
    // backslashes can make a space part of a value. Unicode whitespace
    // is data too. This applies with or without a bare language name.
    if let Some((_, attributes)) = info.split_once('{')
        && (attributes.contains(['"', '\''])
            || attributes.contains("\\ ")
            || attributes.contains("\\\t")
            || attributes.contains(|ch: char| ch.is_whitespace() && !matches!(ch, ' ' | '\t')))
    {
        return None;
    }
    let Some(inner) = braced_code_fence_inner(info) else {
        if let Some(normalized) = normalize_bare_language_attribute_info(info) {
            return Some(normalized);
        }
        if !normalize_generic_info {
            return None;
        }
        let normalized = info.split_whitespace().collect::<Vec<_>>().join(" ");
        return (normalized != info).then_some(normalized);
    };
    if promote_quarto_options && let Some(promoted) = promote_quarto_chunk_header(inner, newline) {
        return Some(promoted);
    }
    let mut seen_classes = Vec::<String>::new();
    let mut tokens = Vec::<&str>::new();
    for token in inner.split_whitespace() {
        if let Some(class) = token.strip_prefix('.') {
            let class_key = class.to_ascii_lowercase();
            if seen_classes.iter().any(|seen| seen == &class_key) {
                continue;
            }
            seen_classes.push(class_key);
        } else if tokens.is_empty() && !token.starts_with('#') && !token.contains('=') {
            seen_classes.push(token.trim_start_matches('.').to_ascii_lowercase());
        } else if !token.starts_with('#')
            && !token.contains('=')
            && seen_classes
                .iter()
                .any(|seen| seen == &token.trim_start_matches('.').to_ascii_lowercase())
        {
            continue;
        }
        tokens.push(token);
    }
    if tokens.is_empty() {
        return None;
    }
    let normalized = format!("{{{}}}", tokens.join(" "));
    (normalized != info).then_some(normalized)
}

fn normalize_bare_language_attribute_info(info: &str) -> Option<String> {
    let (language, rest) = info.split_once(char::is_whitespace)?;
    if language.is_empty()
        || language.starts_with('{')
        || language.starts_with('#')
        || language.contains('=')
    {
        return None;
    }
    let rest = rest.trim();
    let inner = rest
        .strip_prefix('{')
        .and_then(|value| value.strip_suffix('}'))?;

    let language_key = language.trim_start_matches('.').to_ascii_lowercase();
    let mut changed = false;
    let mut tokens = Vec::new();
    for token in inner.split_whitespace() {
        if let Some(class) = token.strip_prefix('.')
            && class.eq_ignore_ascii_case(&language_key)
        {
            changed = true;
            continue;
        }
        tokens.push(token);
    }
    if !changed {
        return None;
    }
    if tokens.is_empty() {
        Some(language.to_owned())
    } else {
        Some(format!("{} {{{}}}", language, tokens.join(" ")))
    }
}

fn promote_quarto_chunk_header(inner: &str, newline: &str) -> Option<String> {
    if newline.is_empty() || !inner.contains(',') {
        return None;
    }
    let parts = inner.split(',').map(str::trim).collect::<Vec<_>>();
    let (language, options) = parts.split_first()?;
    let language = language.trim_start_matches('.');
    if language.is_empty()
        || language.contains(char::is_whitespace)
        || language.starts_with('#')
        || language.contains('=')
        || options.is_empty()
    {
        return None;
    }

    let mut lines = Vec::with_capacity(options.len());
    for option in options {
        let (key, value) = option.split_once('=')?;
        let key = key.trim();
        let value = normalize_quarto_option_value(value.trim())?;
        if key.is_empty()
            || value.is_empty()
            || !key
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.'))
        {
            return None;
        }
        let line = format!("#| {key}: {value}");
        // Moving an option must not create a directive on the next pass.
        if quarto_skip_line(line.trim_start_matches("#|")) {
            return None;
        }
        lines.push(line);
    }
    Some(format!("{{{language}}}{newline}{}", lines.join(newline)))
}

fn normalize_quarto_option_value(value: &str) -> Option<String> {
    if value.contains(char::is_whitespace) || value.contains(['{', '}', '[', ']']) {
        return None;
    }
    Some(match value {
        "TRUE" | "True" => "true".to_owned(),
        "FALSE" | "False" => "false".to_owned(),
        _ => value.to_owned(),
    })
}

fn split_line_ending(text: &str) -> (&str, &str) {
    if let Some(body) = text.strip_suffix("\r\n") {
        (body, "\r\n")
    } else if let Some(body) = text.strip_suffix('\n') {
        (body, "\n")
    } else if let Some(body) = text.strip_suffix('\r') {
        (body, "\r")
    } else {
        (text, "")
    }
}

pub(super) fn code_fence_local_skip(text: &str) -> bool {
    let Some(fence) = code_fence_at(text) else {
        return false;
    };
    let info = text.trim_start()[fence.len..].trim();
    code_fence_info_has_exact_local_skip(info)
}

fn code_fence_info_has_exact_local_skip(info: &str) -> bool {
    let tokens = info
        .split_whitespace()
        .map(code_fence_info_token)
        .collect::<Vec<_>>();
    for (index, token) in tokens.iter().enumerate() {
        if *token == "fmt:skip" && local_skip_directive_ends(&tokens, index + 1) {
            return true;
        }
        if *token == "fmt:"
            && tokens.get(index + 1).copied() == Some("skip")
            && local_skip_directive_ends(&tokens, index + 2)
        {
            return true;
        }
    }
    false
}

fn code_fence_info_token(token: &str) -> &str {
    token
        .trim_start_matches('{')
        .trim_end_matches('}')
        .trim_end_matches(',')
}

fn local_skip_directive_ends(tokens: &[&str], start: usize) -> bool {
    start >= tokens.len()
        || (tokens.get(start).copied() == Some("scope=next") && start + 1 == tokens.len())
}

fn quarto_skip_line(content: &str) -> bool {
    matches!(
        content.trim(),
        "fmt: skip" | "fmt:skip" | "fmt: skip scope=next"
    )
}

/// First line past the initial options, or None for a local skip.
pub(super) fn quarto_options_end(
    source: &SourceBuffer,
    mut line: usize,
    closing: usize,
) -> Option<usize> {
    while line < closing {
        let trimmed = source.line_text(line).trim_start();
        if trimmed.starts_with("#|") {
            if quarto_skip_line(trimmed.trim_start_matches("#|")) {
                return None;
            }
            line += 1;
            continue;
        }
        break;
    }
    Some(line)
}
