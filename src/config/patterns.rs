//! Git-style patterns used by both project file-selection lists.
//! Command-line globs and ignore files are handled separately by `ignore`.

use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use regex_automata::{meta::Regex, util::syntax};

use crate::diagnostic::{Result, YamarkError};

/// Positive patterns from `[format] include`, relative to the config directory.
#[derive(Debug, Clone)]
pub struct IncludePatterns(Arc<[Include]>);

#[derive(Debug)]
struct Include {
    prefix: PathBuf,
    matcher: Pattern,
}

/// Patterns from `[format] exclude`, relative to the config directory.
#[derive(Debug, Clone)]
pub struct ExcludePatterns(Arc<[Pattern]>);

#[derive(Debug)]
struct Pattern {
    regex: Regex,
    negative: bool,
    directory: bool,
}

impl IncludePatterns {
    pub(super) fn parse(value: &toml::Value) -> Result<Self> {
        parse_patterns(value, "include", |text, matcher| Include {
            prefix: text
                .trim_start_matches('/')
                .split('/')
                .map_while(literal_component)
                .collect(),
            matcher,
        })
        .map(Self)
    }

    pub(super) fn names_directory(&self, relative: &Path) -> bool {
        self.0.iter().any(|rule| rule.prefix.starts_with(relative))
    }

    // One rule must both name the protected prefix and match the file.
    // Otherwise **/* could select siblings of an explicitly included file.
    pub(super) fn includes(&self, relative: &Path, prefix: &Path) -> bool {
        self.0
            .iter()
            .filter(|rule| rule.prefix.starts_with(prefix))
            .any(|rule| {
                let patterns = std::slice::from_ref(&rule.matcher);
                if rule.matcher.directory {
                    matches_parent(patterns, relative)
                } else {
                    matches(patterns, relative, false)
                }
            })
    }
}

impl ExcludePatterns {
    pub(super) fn parse(value: &toml::Value) -> Result<Self> {
        parse_patterns(value, "exclude", |_, pattern| pattern).map(Self)
    }

    pub(super) fn excludes(&self, relative: &Path) -> bool {
        // A file-level ! exception cannot reopen an excluded directory.
        matches(&self.0, relative, false) || matches_parent(&self.0, relative)
    }
}

fn matches_parent(patterns: &[Pattern], relative: &Path) -> bool {
    // The empty parent of a top-level file is the config root itself.
    relative
        .ancestors()
        .skip(1)
        .filter(|dir| !dir.as_os_str().is_empty())
        .any(|dir| matches(patterns, dir, true))
}

fn matches(patterns: &[Pattern], relative: &Path, is_dir: bool) -> bool {
    let path = relative.as_os_str().as_encoded_bytes();
    #[cfg(windows)]
    let normalized = path
        .iter()
        .map(|&b| if b == b'\\' { b'/' } else { b })
        .collect::<Vec<_>>();
    #[cfg(windows)]
    let path = normalized.as_slice();
    // At each level the last matching pattern wins.
    patterns
        .iter()
        .rev()
        .find(|pattern| (is_dir || !pattern.directory) && pattern.regex.is_match(path))
        .is_some_and(|pattern| !pattern.negative)
}

fn parse_patterns<T>(
    value: &toml::Value,
    key: &str,
    rule: impl Fn(&str, Pattern) -> T,
) -> Result<Arc<[T]>> {
    let invalid = || YamarkError::new(format!("format.{key} must be an array of strings"));
    let mut patterns = Vec::new();
    for value in value.as_array().ok_or_else(invalid)? {
        let mut text = value.as_str().ok_or_else(invalid)?;
        if text.starts_with('#') {
            continue;
        }
        if key == "include" && text.starts_with('!') {
            return Err(YamarkError::new(
                "format.include accepts positive globs only. Use format.exclude to exclude files",
            ));
        }
        // Only unescaped trailing spaces are insignificant in a Git pattern.
        while let Some(prefix) = text.strip_suffix(' ') {
            if prefix.bytes().rev().take_while(|&b| b == b'\\').count() % 2 == 1 {
                break;
            }
            text = prefix;
        }
        if let Some(pattern) = parse_pattern(text, key)? {
            patterns.push(rule(text, pattern));
        }
    }
    Ok(patterns.into())
}

// Backslash escapes the next character, including glob metacharacters.
fn literal_component(part: &str) -> Option<String> {
    let mut chars = part.chars();
    let mut literal = String::new();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => literal.push(chars.next()?),
            '*' | '?' | '[' => return None,
            _ => literal.push(ch),
        }
    }
    Some(literal)
}

// Compile the Git pattern to a byte regex. Recursive wildcard matching can
// revisit the same suffix exponentially often when a path contains many **/.
fn parse_pattern(pattern: &str, key: &str) -> Result<Option<Pattern>> {
    let error = |msg: &str| {
        YamarkError::new(format!(
            "format.{key}: error parsing glob '{pattern}': {msg}"
        ))
    };
    let negative = pattern.starts_with('!');
    let text = pattern.strip_prefix('!').unwrap_or(pattern);
    let directory = text.ends_with('/');
    let text = text.strip_suffix('/').unwrap_or(text);
    if text.is_empty() {
        return Ok(None);
    }
    // A slash anywhere except at the end anchors a rule to the config root.
    let mut re = String::from("^");
    if !text.contains('/') {
        re.push_str("(?:.*/)?");
    }
    let text = text.strip_prefix('/').unwrap_or(text);
    let mut bytes = text.as_bytes().iter();
    while let Some(&byte) = bytes.next() {
        match byte {
            b'\\' => {
                let escaped = bytes.next().ok_or_else(|| error("dangling escape"))?;
                write!(re, "\\x{escaped:02x}").unwrap();
            }
            b'?' => re.push_str("[^/]"),
            b'*' => {
                // Only a complete ** path component can cross directories.
                let start = text.len() - bytes.len() - 1;
                let recursive = (start == 0 || text.as_bytes()[start - 1] == b'/')
                    && bytes.as_slice().starts_with(b"*");
                while bytes.as_slice().starts_with(b"*") {
                    bytes.next();
                }
                if recursive && bytes.as_slice().starts_with(b"/") {
                    bytes.next();
                    re.push_str("(?:.*/)?");
                } else if recursive && bytes.as_slice().is_empty() {
                    re.push_str(".*");
                } else {
                    re.push_str("[^/]*");
                }
            }
            b'[' => append_class(&mut bytes, &mut re).map_err(|msg| error(&msg))?,
            // Encode literals as bytes so no regex metacharacter can leak
            // through, even in an escaped or non-ASCII filename.
            _ => write!(re, "\\x{byte:02x}").unwrap(),
        }
    }
    re.push('$');
    let regex = Regex::builder()
        .syntax(
            syntax::Config::new()
                .utf8(false)
                .unicode(false)
                .dot_matches_new_line(true),
        )
        .build(&re)
        .map_err(|err| error(&err.to_string()))?;
    Ok(Some(Pattern {
        regex,
        negative,
        directory,
    }))
}

fn append_class(
    bytes: &mut std::slice::Iter<'_, u8>,
    re: &mut String,
) -> std::result::Result<(), String> {
    // A class can never match a path separator, even when negated or when
    // a range or a POSIX class would otherwise contain it.
    re.push_str("[[");
    if matches!(bytes.as_slice().first(), Some(b'!' | b'^')) {
        bytes.next();
        re.push('^');
    }
    let next_member = |bytes: &mut std::slice::Iter<'_, u8>| {
        bytes.next().copied().ok_or("unclosed character class")
    };
    let mut previous = None;
    let mut first = true;
    loop {
        let mut byte = next_member(bytes)?;
        if byte == b']' && !first {
            break;
        }
        first = false;
        if byte == b'['
            && let Some(posix) = bytes.as_slice().strip_prefix(b":")
            && let Some(close) = posix.iter().position(|&b| b == b']')
            && let Some(name) = posix[..close].strip_suffix(b":")
        {
            let name = String::from_utf8_lossy(name);
            match name.as_ref() {
                "space" => re.push_str(r" \t\n\r"),
                "alnum" | "alpha" | "blank" | "cntrl" | "digit" | "graph" | "lower" | "print"
                | "punct" | "upper" | "xdigit" => write!(re, "[:{name}:]").unwrap(),
                _ => return Err(format!("unknown POSIX character class [:{name}:]")),
            }
            *bytes = posix[close + 1..].iter();
            previous = None;
        } else if byte == b'-'
            && let Some(start) = previous.take()
            && bytes.as_slice().first() != Some(&b']')
        {
            let mut end = next_member(bytes)?;
            if end == b'\\' {
                end = next_member(bytes)?;
            }
            if start > end {
                return Err(format!(
                    "invalid range; '{}' > '{}'",
                    char::from(start),
                    char::from(end)
                ));
            }
            write!(re, "-\\x{end:02x}").unwrap();
        } else {
            if byte == b'\\' {
                byte = next_member(bytes)?;
            }
            write!(re, "\\x{byte:02x}").unwrap();
            previous = Some(byte);
        }
    }
    re.push_str("]&&[^/]]");
    Ok(())
}
