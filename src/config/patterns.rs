//! Git-style patterns used by both project file-selection lists.
//! Command-line globs and ignore files are handled separately by `ignore`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gix_glob::{
    Pattern,
    pattern::{Case, Mode},
    wildmatch,
};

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
                if rule.matcher.mode.contains(Mode::MUST_BE_DIR) {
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
    let basename = path.iter().rposition(|&b| b == b'/').map(|pos| pos + 1);
    // At each level the last matching pattern wins.
    patterns
        .iter()
        .rev()
        .find(|pattern| {
            pattern.matches_repo_relative_path(
                path.into(),
                basename,
                Some(is_dir),
                Case::Sensitive,
                wildmatch::Mode::NO_MATCH_SLASH_LITERAL,
            )
        })
        .is_some_and(|pattern| !pattern.is_negative())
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

// Wildmatch treats malformed classes as nonmatches. Diagnose them while loading
// the config so a typo in an exclusion cannot silently allow an in-place write.
fn parse_pattern(pattern: &str, key: &str) -> Result<Option<Pattern>> {
    let error = |msg: &str| {
        YamarkError::new(format!(
            "format.{key}: error parsing glob '{pattern}': {msg}"
        ))
    };
    let mut bytes = pattern.as_bytes().iter();
    let mut normalized = Vec::new();
    let mut start = 0;
    let mut star_runs = 0;
    let next_member = |bytes: &mut std::slice::Iter<'_, u8>| {
        bytes
            .next()
            .copied()
            .ok_or_else(|| error("unclosed character class"))
    };
    while let Some(&byte) = bytes.next() {
        if byte == b'\\' {
            bytes.next().ok_or_else(|| error("dangling escape"))?;
            continue;
        }
        // gix-glob returns a nonmatch at recursion depth 64. Each run of
        // wildcard stars can consume one level, including a single **.
        if byte == b'*' && !bytes.as_slice().starts_with(b"*") {
            star_runs += 1;
            if star_runs == 64 {
                return Err(error("at most 63 runs of wildcard '*' are supported"));
            }
        }
        if byte != b'[' {
            continue;
        }
        if matches!(bytes.as_slice().first(), Some(b'!' | b'^')) {
            bytes.next();
        }
        let mut previous = None;
        let mut first = true;
        loop {
            let byte = next_member(&mut bytes)?;
            if byte == b']' && !first {
                break;
            }
            first = false;
            if byte == b'['
                && let Some(posix) = bytes.as_slice().strip_prefix(b":")
                && let Some(close) = posix.iter().position(|&b| b == b']')
                && let Some(name) = posix[..close].strip_suffix(b":")
            {
                const CLASSES: &str =
                    "alnum alpha blank cntrl digit graph lower print punct space upper xdigit";
                if !CLASSES
                    .split_ascii_whitespace()
                    .any(|class| class.as_bytes() == name)
                {
                    return Err(error(&format!(
                        "unknown POSIX character class [:{}:]",
                        String::from_utf8_lossy(name)
                    )));
                }
                bytes = posix[close + 1..].iter();
                previous = None;
            } else if byte == b'-'
                && let Some(start) = previous.take()
                && bytes.as_slice().first() != Some(&b']')
            {
                let mut end = next_member(&mut bytes)?;
                if end == b'\\' {
                    end = next_member(&mut bytes)?;
                }
                if start > end {
                    return Err(error(&format!(
                        "invalid range; '{}' > '{}'",
                        char::from(start),
                        char::from(end)
                    )));
                }
            } else if byte == b'\\' {
                previous = Some(next_member(&mut bytes)?);
            } else {
                if byte == b'[' && bytes.as_slice().starts_with(b":") {
                    // Without a terminating ":]", Git treats the '[' as a
                    // literal member. Escape it explicitly for gix wildmatch.
                    let bracket = pattern.len() - bytes.len() - 1;
                    normalized.extend_from_slice(&pattern.as_bytes()[start..bracket]);
                    normalized.push(b'\\');
                    start = bracket;
                }
                previous = Some(byte);
            }
        }
    }
    if normalized.is_empty() {
        return Ok(Pattern::from_bytes(pattern.as_bytes()));
    }
    normalized.extend_from_slice(&pattern.as_bytes()[start..]);
    Ok(Pattern::from_bytes(&normalized))
}
