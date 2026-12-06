//! Git-style patterns for the config's explicit file exclusions.

use std::path::Path;
use std::sync::Arc;

use gix_glob::{Pattern, pattern::Case, wildmatch};

use crate::diagnostic::{Result, YamarkError};

/// Exclusion patterns parsed from `[format] exclude` and matched relative to
/// the config directory.
#[derive(Debug, Clone)]
pub struct ExcludePatterns(Arc<[Pattern]>);

impl ExcludePatterns {
    pub(super) fn parse(value: &toml::Value) -> Result<Self> {
        let invalid = || YamarkError::new("format.exclude must be an array of strings");
        let mut patterns = Vec::new();
        for value in value.as_array().ok_or_else(invalid)? {
            let mut text = value.as_str().ok_or_else(invalid)?;
            if text.starts_with('#') {
                continue;
            }
            // Only unescaped trailing spaces are insignificant in a Git pattern.
            while let Some(prefix) = text.strip_suffix(' ') {
                if prefix.bytes().rev().take_while(|&b| b == b'\\').count() % 2 == 1 {
                    break;
                }
                text = prefix;
            }
            if let Some(pattern) = parse_pattern(text)? {
                patterns.push(pattern);
            }
        }
        Ok(Self(patterns.into()))
    }

    pub(crate) fn excludes(&self, relative: &Path) -> bool {
        let path = relative.as_os_str().as_encoded_bytes();
        #[cfg(windows)]
        let normalized = path
            .iter()
            .map(|&b| if b == b'\\' { b'/' } else { b })
            .collect::<Vec<_>>();
        #[cfg(windows)]
        let path = normalized.as_slice();
        let mut path = path;
        let mut is_dir = false;
        // At each level the last matching pattern wins. An excluded parent
        // directory keeps the file excluded regardless of a file-level '!'.
        while !path.is_empty() {
            let slash = path.iter().rposition(|&b| b == b'/');
            if let Some(pattern) = self.0.iter().rev().find(|pattern| {
                pattern.matches_repo_relative_path(
                    path.into(),
                    slash.map(|pos| pos + 1),
                    Some(is_dir),
                    Case::Sensitive,
                    wildmatch::Mode::NO_MATCH_SLASH_LITERAL,
                )
            }) && !pattern.is_negative()
            {
                return true;
            }
            let Some(slash) = slash else { break };
            path = &path[..slash];
            is_dir = true;
        }
        false
    }
}

// Wildmatch treats malformed classes as nonmatches. Diagnose them while loading
// the config so a typo in an exclusion cannot silently allow an in-place write.
fn parse_pattern(pattern: &str) -> Result<Option<Pattern>> {
    let error = |msg: &str| {
        YamarkError::new(format!(
            "format.exclude: error parsing glob '{pattern}': {msg}"
        ))
    };
    let mut bytes = pattern.as_bytes().iter();
    let mut normalized = Vec::new();
    let mut start = 0;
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
