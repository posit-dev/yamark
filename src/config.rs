mod selection;

use selection::Include;
pub(crate) use selection::{SelectionCache, discover_format_config_path, should_descend};

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use ignore::overrides::{Override, OverrideBuilder};

use crate::core::directives::TemplateDelimiter;
use crate::core::document::{AbbreviationOverrides, MarkdownTableWidths, MarkdownWrap};
use crate::diagnostic::{Diagnostic, Result, YamarkError};
use crate::plugins::{ExternalFormatter, ExternalFormatterMode, builtin_formatter};

#[derive(Debug, Clone)]
pub struct Config {
    pub format: FormatConfig,
    pub template_delimiters: Vec<TemplateDelimiter>,
    pub embedded_markdown_template_delimiters: Vec<TemplateDelimiter>,
    pub markdown_standalone_template_delimiters: Vec<TemplateDelimiter>,
    pub embedded_formatters: BTreeMap<String, ExternalFormatter>,
    pub path_configs: Vec<PathConfig>,
    pub config_dir: Option<PathBuf>,
}

/// Formatting settings from the `[format]` table.
///
/// ```
/// use yamark::config::FormatConfig;
///
/// let format = FormatConfig {
///     compact: Some(true),
///     ..Default::default()
/// };
/// ```
#[derive(Debug, Clone, Default)]
pub struct FormatConfig {
    pub compact: Option<bool>,
    pub skip_embedded_formatters: bool,
    pub markdown_wrap: Option<MarkdownWrap>,
    pub markdown_table_widths: Option<MarkdownTableWidths>,
    pub markdown_horizontal_rule: Option<&'static str>,
    pub abbreviations: AbbreviationOverrides,
    pub include: Option<IncludePatterns>,
    pub exclude: Option<ExcludePatterns>,
}

/// Compiled `[format] include` globs, relative to the config directory.
#[derive(Debug, Clone)]
pub struct IncludePatterns(Arc<[Include]>);

/// Compiled `[format] exclude` globs, relative to the config directory.
#[derive(Debug, Clone)]
pub struct ExcludePatterns(Arc<Override>);

#[derive(Debug, Clone)]
pub struct PathConfig {
    pub path: PathBuf,
    pub template_replace: Option<Vec<TemplateDelimiter>>,
    pub template_add: Vec<TemplateDelimiter>,
    pub embedded_markdown_template_replace: Option<Vec<TemplateDelimiter>>,
    pub embedded_markdown_template_add: Vec<TemplateDelimiter>,
}

impl Default for Config {
    fn default() -> Self {
        let template_delimiters = default_template_delimiters();
        Self {
            format: FormatConfig::default(),
            embedded_markdown_template_delimiters: template_delimiters.clone(),
            template_delimiters,
            markdown_standalone_template_delimiters: Vec::new(),
            embedded_formatters: BTreeMap::new(),
            path_configs: Vec::new(),
            config_dir: None,
        }
    }
}

impl Config {
    pub(crate) fn from_optional_path(path: Option<&Path>) -> Result<Option<Self>> {
        path.map(Self::from_path).transpose()
    }

    pub fn from_path(path: &Path) -> Result<Self> {
        let input = fs::read_to_string(path).map_err(|err| {
            YamarkError::from(
                Diagnostic::error(format!("failed to read config: {err}")).with_path(path),
            )
        })?;
        let mut config = Self::from_toml_str(&input).map_err(|err| err.with_path(path))?;
        config.config_dir = path.parent().map(absolute_normalized_path);
        Ok(config)
    }

    pub fn from_toml_str(input: &str) -> Result<Self> {
        let table = input
            .parse::<toml::Table>()
            .map_err(|err| YamarkError::new(format!("invalid yamark.toml: {err}")))?;
        let mut config = Config::default();

        for key in table.keys() {
            if !matches!(key.as_str(), "template" | "embedded" | "format" | "paths") {
                return Err(YamarkError::new(format!("unknown config key: {key}")));
            }
        }

        if let Some(template) = table.get("template") {
            apply_template_layer(template, &mut config.template_delimiters, "template")?;
            apply_template_layer(
                template,
                &mut config.embedded_markdown_template_delimiters,
                "template",
            )?;
        }
        if let Some(format) = table.get("format") {
            apply_format_layer(format, &mut config.format)?;
        }
        if let Some(embedded_value) = table.get("embedded") {
            let embedded = embedded_value
                .as_table()
                .ok_or_else(|| YamarkError::new("embedded config must be a table"))?;
            for (name, value) in embedded {
                let trimmed = name.trim();
                if trimmed.is_empty() || trimmed != name {
                    return Err(YamarkError::new(
                        "embedded formatter names must be non-empty and trimmed",
                    ));
                }
                if reserved_embedded_name(name) {
                    return Err(YamarkError::new(format!(
                        "reserved fmt directive name: {name}"
                    )));
                }
                let formatter = parse_embedded_formatter(value)?;
                config.embedded_formatters.insert(name.clone(), formatter);
            }
        }
        if let Some(paths) = table.get("paths") {
            config.path_configs = parse_path_configs(paths)?;
        }
        Ok(config)
    }

    pub fn for_formatted_path(&self, path: &Path) -> Self {
        if self.path_configs.is_empty() {
            return self.clone();
        }
        let mut config = self.clone();
        let relative = self.relative_formatted_path(path);
        let mut matching = self
            .path_configs
            .iter()
            .filter(|path_config| relative.starts_with(&path_config.path))
            .collect::<Vec<_>>();
        matching.sort_by_key(|path_config| path_config.path.components().count());
        for path_config in matching {
            if let Some(replace) = &path_config.template_replace {
                config.template_delimiters = replace.clone();
            }
            config
                .template_delimiters
                .extend(path_config.template_add.clone());
            if let Some(replace) = &path_config.embedded_markdown_template_replace {
                config.embedded_markdown_template_delimiters = replace.clone();
            }
            config
                .embedded_markdown_template_delimiters
                .extend(path_config.embedded_markdown_template_add.clone());
        }
        config
    }

    /// Returns the path below the config directory, or `None` outside it.
    ///
    /// As in Git, exclusions select names: names below the config directory are
    /// kept as written, so a symlink matches by its own name rather than its
    /// target's. The config directory is identified by its canonical path,
    /// allowing symlinks above it and nonexistent virtual stdin paths.
    /// `[paths]` keys instead match the resolved location of a file.
    fn written_path_below_config_dir<'a>(&self, path: &'a Path) -> Option<&'a Path> {
        let cwd;
        let base = match self.config_dir.as_deref() {
            Some(base) => base,
            None => {
                cwd = fs::canonicalize(".").ok()?;
                &cwd
            }
        };
        written_path_below(path, base)
    }

    fn relative_formatted_path(&self, path: &Path) -> PathBuf {
        let base = self.config_dir.as_deref().unwrap_or_else(|| Path::new("."));
        let path = absolute_normalized_path(path);
        let base = absolute_normalized_path(base);
        path.strip_prefix(&base).unwrap_or(&path).to_path_buf()
    }
}

/// Recognize aliases of the base while preserving written names below it.
/// Use the outermost matching ancestor, consistent with the prefix match.
pub(crate) fn written_path_below<'a>(path: &'a Path, base: &Path) -> Option<&'a Path> {
    if let Ok(relative) = path.strip_prefix(base) {
        return Some(relative);
    }
    let base = fs::canonicalize(base).ok()?;
    // A walk root can itself be an alias of the base.
    let ancestors = path.ancestors().collect::<Vec<_>>();
    let ancestor = ancestors
        .into_iter()
        .rev()
        .find(|ancestor| fs::canonicalize(ancestor).is_ok_and(|dir| dir == base))?;
    path.strip_prefix(ancestor).ok()
}

/// Preserve written symlink names while resolving each `..` to its filesystem
/// parent. A missing directory in a virtual stdin path has only a lexical parent.
pub(crate) fn written_absolute_path(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    if !absolute.components().any(|c| c == Component::ParentDir) {
        return absolute;
    }
    let mut written = PathBuf::new();
    for component in absolute.components() {
        if component != Component::ParentDir {
            written.push(component.as_os_str());
            continue;
        }
        let parent = fs::canonicalize(written.join(".."));
        written.pop();
        if let Ok(parent) = parent {
            // A symlink followed by `..` can land elsewhere. Keep the deepest
            // written prefix that still leads to this parent.
            written = written
                .ancestors()
                .find_map(|prefix| {
                    let resolved = fs::canonicalize(prefix).ok()?;
                    Some(prefix.join(parent.strip_prefix(resolved).ok()?))
                })
                .unwrap_or(parent);
        }
    }
    written
}

fn absolute_normalized_path(path: &Path) -> PathBuf {
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    // A virtual stdin path may not exist. Canonicalize its deepest existing
    // ancestor so it can be compared with the canonical config directory,
    // including through symlinks and on Windows.
    for ancestor in path.ancestors() {
        if let Ok(canonical) = fs::canonicalize(ancestor) {
            let rest = path
                .strip_prefix(ancestor)
                .expect("an ancestor is a prefix of its path");
            return push_normalized(canonical, rest);
        }
    }
    push_normalized(PathBuf::new(), &path)
}

/// Appends `path` to `base`, resolving `.` and `..` lexically.
fn push_normalized(mut base: PathBuf, path: &Path) -> PathBuf {
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                base.pop();
            }
            Component::Normal(part) => base.push(part),
            Component::RootDir | Component::Prefix(_) => base.push(component.as_os_str()),
        }
    }
    base
}

fn default_template_delimiters() -> Vec<TemplateDelimiter> {
    vec![
        TemplateDelimiter {
            open: "{{".to_owned(),
            close: "}}".to_owned(),
        },
        TemplateDelimiter {
            open: "{%".to_owned(),
            close: "%}".to_owned(),
        },
        TemplateDelimiter {
            open: "{#".to_owned(),
            close: "#}".to_owned(),
        },
        TemplateDelimiter {
            open: "<%".to_owned(),
            close: "%>".to_owned(),
        },
    ]
}

pub fn discover_config_path(path: &Path) -> Option<PathBuf> {
    // Resolve .. before walking parents, including for virtual stdin paths.
    // A directory left via .. is not an ancestor of the selected file.
    find_config_above(&written_absolute_path(path))
}

fn find_config_above(absolute: &Path) -> Option<PathBuf> {
    absolute
        .ancestors()
        .skip(1)
        .map(|dir| dir.join("yamark.toml"))
        .find(|candidate| candidate.is_file())
}

fn apply_template_layer(
    value: &toml::Value,
    delimiters: &mut Vec<TemplateDelimiter>,
    context: &str,
) -> Result<()> {
    let table = value
        .as_table()
        .ok_or_else(|| YamarkError::new(format!("{context} must be a table")))?;
    for key in table.keys() {
        if !matches!(key.as_str(), "replace_delimiters" | "add_delimiters") {
            return Err(YamarkError::new(format!(
                "unknown template config key: {context}.{key}"
            )));
        }
    }
    if let Some(replace) = table.get("replace_delimiters") {
        *delimiters = parse_delimiters(replace, &format!("{context}.replace_delimiters"))?;
    }
    if let Some(add) = table.get("add_delimiters") {
        delimiters.extend(parse_delimiters(add, &format!("{context}.add_delimiters"))?);
    }
    Ok(())
}

fn apply_format_layer(value: &toml::Value, format: &mut FormatConfig) -> Result<()> {
    let table = value
        .as_table()
        .ok_or_else(|| YamarkError::new("format config must be a table"))?;
    for key in table.keys() {
        if !matches!(
            key.as_str(),
            "compact"
                | "skip_embedded_formatters"
                | "wrap"
                | "table_widths"
                | "markdown_horizontal_rule"
                | "abbreviations"
                | "include"
                | "exclude"
        ) {
            return Err(YamarkError::new(format!(
                "unknown format config key: format.{key}"
            )));
        }
    }
    if let Some(value) = table.get("compact") {
        format.compact = Some(
            value
                .as_bool()
                .ok_or_else(|| YamarkError::new("format.compact must be a boolean"))?,
        );
    }
    if let Some(value) = table.get("skip_embedded_formatters") {
        format.skip_embedded_formatters = value
            .as_bool()
            .ok_or_else(|| YamarkError::new("format.skip_embedded_formatters must be a boolean"))?;
    }
    if let Some(value) = table.get("wrap") {
        let value = value
            .as_str()
            .ok_or_else(|| YamarkError::new("format.wrap must be a string"))?;
        format.markdown_wrap = Some(
            MarkdownWrap::parse(value).map_err(|err| YamarkError::new(format!("format.{err}")))?,
        );
    }
    if let Some(value) = table.get("table_widths") {
        let value = value
            .as_str()
            .ok_or_else(|| YamarkError::new("format.table_widths must be a string"))?;
        format.markdown_table_widths = Some(
            MarkdownTableWidths::parse(value)
                .map_err(|_| YamarkError::new("format.table_widths must be fit or preserve"))?,
        );
    }
    if let Some(value) = table.get("markdown_horizontal_rule") {
        let marker = value
            .as_str()
            .ok_or_else(|| YamarkError::new("format.markdown_horizontal_rule must be a string"))?;
        format.markdown_horizontal_rule = Some(match marker {
            "---" => "---",
            "***" => "***",
            _ => {
                return Err(YamarkError::new(
                    "format.markdown_horizontal_rule must be \"---\" or \"***\"",
                ));
            }
        });
    }
    if let Some(value) = table.get("abbreviations") {
        format.abbreviations = parse_abbreviations(value)?;
    }
    if let Some(value) = table.get("include") {
        let patterns = path_patterns(value, "include")?;
        format.include = Some(IncludePatterns(
            patterns
                .into_iter()
                .map(Include::parse)
                .collect::<Result<_>>()?,
        ));
    }
    if let Some(value) = table.get("exclude") {
        let patterns = path_patterns(value, "exclude")?;
        let matcher = build_globs(Path::new(""), patterns)
            .map_err(|err| YamarkError::new(format!("format.exclude: {err}")))?;
        format.exclude = Some(ExcludePatterns(Arc::new(matcher)));
    }
    Ok(())
}

fn path_patterns<'a>(value: &'a toml::Value, key: &str) -> Result<Vec<&'a str>> {
    value
        .as_array()
        .and_then(|patterns| {
            patterns
                .iter()
                .map(toml::Value::as_str)
                .collect::<Option<Vec<_>>>()
        })
        .ok_or_else(|| YamarkError::new(format!("format.{key} must be an array of strings")))
}

// Match explicit globs with ripgrep's --glob parser. Project paths are
// already relative to the config directory, so they use an empty root.
pub(crate) fn build_globs<'a>(
    root: &Path,
    patterns: impl IntoIterator<Item = &'a str>,
) -> std::result::Result<Override, ignore::Error> {
    let mut builder = OverrideBuilder::new(root);
    for pattern in patterns {
        // The parser discards comments and empty rules. Silently dropping a
        // filter could leave an unintended file open to in-place writes.
        let err = if pattern.starts_with('#') {
            "escape the leading # as \\#"
        } else if pattern.trim().is_empty()
            || matches!(pattern.trim_end_matches(' '), "!" | "/" | "!/")
        {
            "expected a nonempty glob"
        } else {
            builder.add(pattern)?;
            continue;
        };
        return Err(ignore::Error::Glob {
            glob: Some(pattern.to_owned()),
            err: err.into(),
        });
    }
    builder.build()
}

fn parse_abbreviations(value: &toml::Value) -> Result<AbbreviationOverrides> {
    let table = value
        .as_table()
        .ok_or_else(|| YamarkError::new("format.abbreviations must be a table"))?;
    let mut edits = Vec::new();
    for (key, words) in table {
        if !matches!(key.as_str(), "add" | "remove") {
            return Err(YamarkError::new(format!(
                "unknown format config key: format.abbreviations.{key}"
            )));
        }
        let words = words
            .as_array()
            .and_then(|words| {
                words
                    .iter()
                    .map(toml::Value::as_str)
                    .collect::<Option<Vec<_>>>()
            })
            .ok_or_else(|| {
                YamarkError::new(format!(
                    "format.abbreviations.{key} must be an array of strings"
                ))
            })?;
        for word in words {
            if !AbbreviationOverrides::accepts(word) {
                return Err(YamarkError::new(format!(
                    "format.abbreviations.{key}: \"{word}\" must contain only letters, digits, and periods and end with a period"
                )));
            }
            if edits
                .iter()
                .any(|(listed, add)| *listed == word && *add != (key == "add"))
            {
                return Err(YamarkError::new(format!(
                    "format.abbreviations lists \"{word}\" in both add and remove"
                )));
            }
            edits.push((word, key == "add"));
        }
    }
    Ok(AbbreviationOverrides::default().with(edits))
}

fn parse_delimiters(value: &toml::Value, context: &str) -> Result<Vec<TemplateDelimiter>> {
    let entries = value
        .as_array()
        .ok_or_else(|| YamarkError::new(format!("{context} must be an array")))?;
    let mut delimiters = Vec::with_capacity(entries.len());
    for entry in entries {
        let table = entry
            .as_table()
            .ok_or_else(|| YamarkError::new(format!("{context} entries must be tables")))?;
        for key in table.keys() {
            if !matches!(key.as_str(), "open" | "close") {
                return Err(YamarkError::new(format!(
                    "unknown template delimiter key: {context}.{key}"
                )));
            }
        }
        let open = table
            .get("open")
            .and_then(toml::Value::as_str)
            .ok_or_else(|| YamarkError::new(format!("{context}.open is required")))?;
        let close = table
            .get("close")
            .and_then(toml::Value::as_str)
            .ok_or_else(|| YamarkError::new(format!("{context}.close is required")))?;
        if open.is_empty() {
            return Err(YamarkError::new(format!(
                "{context}.open must not be empty"
            )));
        }
        if close.is_empty() {
            return Err(YamarkError::new(format!(
                "{context}.close must not be empty"
            )));
        }
        delimiters.push(TemplateDelimiter {
            open: open.to_owned(),
            close: close.to_owned(),
        });
    }
    Ok(delimiters)
}

fn parse_path_configs(value: &toml::Value) -> Result<Vec<PathConfig>> {
    let table = value
        .as_table()
        .ok_or_else(|| YamarkError::new("paths config must be a table"))?;
    let mut configs = Vec::new();
    for (path, value) in table {
        let path_buf = validate_path_config_key(path)?;
        let context = format!("paths.{}", path.replace(['/', '\\'], "."));
        let table = value
            .as_table()
            .ok_or_else(|| YamarkError::new(format!("{context} must be a table")))?;
        for key in table.keys() {
            if !matches!(key.as_str(), "template" | "embedded_markdown") {
                return Err(YamarkError::new(format!(
                    "unknown path config key: {context}.{key}"
                )));
            }
        }
        let mut path_config = PathConfig {
            path: path_buf,
            template_replace: None,
            template_add: Vec::new(),
            embedded_markdown_template_replace: None,
            embedded_markdown_template_add: Vec::new(),
        };
        if let Some(template) = table.get("template") {
            let template_context = format!("{context}.template");
            let template = template
                .as_table()
                .ok_or_else(|| YamarkError::new(format!("{template_context} must be a table")))?;
            for key in template.keys() {
                if !matches!(key.as_str(), "replace_delimiters" | "add_delimiters") {
                    return Err(YamarkError::new(format!(
                        "unknown path template config key: {template_context}.{key}"
                    )));
                }
            }
            if let Some(replace) = template.get("replace_delimiters") {
                path_config.template_replace = Some(parse_delimiters(
                    replace,
                    &format!("{template_context}.replace_delimiters"),
                )?);
            }
            if let Some(add) = template.get("add_delimiters") {
                path_config.template_add.extend(parse_delimiters(
                    add,
                    &format!("{template_context}.add_delimiters"),
                )?);
            }
        }
        if let Some(embedded_markdown) = table.get("embedded_markdown") {
            let embedded_template = parse_embedded_markdown_path_config(
                embedded_markdown,
                &format!("{context}.embedded_markdown"),
            )?;
            path_config.embedded_markdown_template_replace = embedded_template.replace;
            path_config
                .embedded_markdown_template_add
                .extend(embedded_template.add);
        }
        configs.push(path_config);
    }
    Ok(configs)
}

#[derive(Debug, Clone, Default)]
struct EmbeddedMarkdownTemplateConfig {
    replace: Option<Vec<TemplateDelimiter>>,
    add: Vec<TemplateDelimiter>,
}

fn parse_embedded_markdown_path_config(
    value: &toml::Value,
    context: &str,
) -> Result<EmbeddedMarkdownTemplateConfig> {
    let table = value
        .as_table()
        .ok_or_else(|| YamarkError::new(format!("{context} must be a table")))?;
    for key in table.keys() {
        if key != "template" {
            return Err(YamarkError::new(format!(
                "unknown path config key: {context}.{key}"
            )));
        }
    }
    let mut parsed = EmbeddedMarkdownTemplateConfig::default();
    if let Some(template) = table.get("template") {
        let template_context = format!("{context}.template");
        let template = template
            .as_table()
            .ok_or_else(|| YamarkError::new(format!("{template_context} must be a table")))?;
        for key in template.keys() {
            if !matches!(key.as_str(), "replace_delimiters" | "add_delimiters") {
                return Err(YamarkError::new(format!(
                    "unknown path template config key: {template_context}.{key}"
                )));
            }
        }
        if let Some(replace) = template.get("replace_delimiters") {
            parsed.replace = Some(parse_delimiters(
                replace,
                &format!("{template_context}.replace_delimiters"),
            )?);
        }
        if let Some(add) = template.get("add_delimiters") {
            parsed.add.extend(parse_delimiters(
                add,
                &format!("{template_context}.add_delimiters"),
            )?);
        }
    }
    Ok(parsed)
}

fn validate_path_config_key(path: &str) -> Result<PathBuf> {
    if path.is_empty() {
        return Err(YamarkError::new("path config keys must not be empty"));
    }
    let path = PathBuf::from(path);
    if path.is_absolute()
        || path.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(YamarkError::new(
            "path config keys must be relative and must not contain ..",
        ));
    }
    Ok(path)
}

fn parse_embedded_formatter(value: &toml::Value) -> Result<ExternalFormatter> {
    let table = value
        .as_table()
        .ok_or_else(|| YamarkError::new("embedded formatter entries must be tables"))?;
    let Some(formatter) = table.get("formatter") else {
        return Err(YamarkError::new(
            "embedded formatter entries must contain formatter",
        ));
    };
    for key in table.keys() {
        if key != "formatter" {
            return Err(YamarkError::new(format!(
                "unknown embedded formatter entry key: {key}"
            )));
        }
    }
    if let Some(name) = formatter.as_str() {
        return builtin_formatter(name).ok_or_else(|| {
            YamarkError::new(format!("unknown embedded formatter shorthand: {name}"))
        });
    }
    let table = formatter
        .as_table()
        .ok_or_else(|| YamarkError::new("embedded formatter must be a string or table"))?;
    for key in table.keys() {
        if !matches!(key.as_str(), "command" | "path_suffix") {
            return Err(YamarkError::new(format!(
                "unknown embedded formatter key: {key}"
            )));
        }
    }
    let command = table
        .get("command")
        .and_then(toml::Value::as_array)
        .ok_or_else(|| YamarkError::new("missing embedded formatter command"))?
        .iter()
        .map(|item| {
            item.as_str().map(ToOwned::to_owned).ok_or_else(|| {
                YamarkError::new("embedded formatter command entries must be strings")
            })
        })
        .collect::<Result<Vec<_>>>()?;
    if command.is_empty() {
        return Err(YamarkError::new(
            "embedded formatter command must not be empty",
        ));
    }
    if !command.iter().any(|arg| arg == "{path}") {
        return Err(YamarkError::new(
            "embedded formatter command must contain {path} as an argv item",
        ));
    }
    if command
        .iter()
        .any(|arg| arg != "{path}" && arg.contains("{path}"))
    {
        return Err(YamarkError::new("{path} must be a complete argv item"));
    }
    let path_suffix = table
        .get("path_suffix")
        .ok_or_else(|| YamarkError::new("missing embedded formatter path_suffix"))?
        .as_str()
        .ok_or_else(|| YamarkError::new("embedded formatter path_suffix must be a string"))?
        .to_owned();
    if path_suffix.is_empty() {
        return Err(YamarkError::new(
            "embedded formatter path_suffix must not be empty",
        ));
    }
    Ok(ExternalFormatter {
        command,
        path_suffix,
        mode: ExternalFormatterMode::Raw,
    })
}

fn reserved_embedded_name(name: &str) -> bool {
    matches!(name, "skip" | "skip file" | "off" | "on" | "table")
}
