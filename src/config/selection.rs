//! File selection is shared by directory walks, explicit paths and editor stdin.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ignore::overrides::Override;

use super::{
    Config, ExcludePatterns, IncludePatterns, build_globs, find_config_above, written_absolute_path,
};
use crate::diagnostic::{Result, YamarkError};

// Case variants can name the same output or metadata on disk. Apply the
// same built-in exclusions to virtual editor paths and on every platform.
fn named_dir(dir: &Path, names: &[&str]) -> bool {
    dir.file_name().is_some_and(|name| {
        names
            .iter()
            .any(|candidate| name.eq_ignore_ascii_case(candidate))
    })
}

fn vcs_dir(dir: &Path) -> bool {
    named_dir(dir, &[".git", ".hg", ".svn", ".jj", ".sl"])
}

fn in_vcs_dir(absolute: &Path) -> bool {
    absolute.ancestors().skip(1).any(vcs_dir)
}

fn default_excluded_dir(dir: &Path) -> bool {
    named_dir(
        dir,
        &[
            ".venv",
            "venv",
            "site-packages",
            ".tox",
            ".nox",
            "renv",
            "revdep",
            ".Rproj.user",
            "node_modules",
            ".quarto",
            "_freeze",
            "_site",
            "_book",
            "site_libs",
        ],
    ) || (dir.join("pkgdown.yml").is_file() && dir.join("index.html").is_file())
}

/// A config copied into generated output cannot authorize formatting its
/// siblings. Use the nearest project outside the entire excluded subtree.
pub(crate) fn discover_format_config_path(path: &Path) -> Option<PathBuf> {
    let absolute = written_absolute_path(path);
    if in_vcs_dir(&absolute) {
        return None;
    }
    project_config(&absolute)
}

fn project_config(absolute: &Path) -> Option<PathBuf> {
    let nearest = find_config_above(absolute)?;
    let outermost = nearest
        .ancestors()
        .skip(1)
        .filter(|dir| default_excluded_dir(dir))
        .last();
    match outermost {
        Some(dir) => find_config_above(dir),
        None => Some(nearest),
    }
}

fn protected_parent(absolute: &Path) -> Option<&Path> {
    absolute
        .ancestors()
        .skip(1)
        .find(|dir| default_excluded_dir(dir))
}

// Cache parsed configs for one invocation. Reuse ancestor lookups only for
// consecutive files in the same written directory, keeping aliases distinct.
#[derive(Default)]
pub(crate) struct SelectionCache {
    configs: BTreeMap<PathBuf, Config>,
    directory: Option<DirectorySelection>,
}

struct DirectorySelection {
    path: PathBuf,
    protected: Option<PathBuf>,
    config: Config,
}

impl SelectionCache {
    pub(crate) fn select(
        &mut self,
        absolute: &Path,
        explicit: Option<&Config>,
    ) -> Result<Option<&Config>> {
        let parent = absolute.parent().expect("a file has a parent directory");
        if self.directory.as_ref().is_none_or(|dir| dir.path != parent) {
            if in_vcs_dir(absolute) {
                return Ok(None);
            }
            let config = if let Some(config) = explicit {
                config.clone()
            } else if let Some(config_path) = project_config(absolute) {
                if !self.configs.contains_key(&config_path) {
                    self.configs
                        .insert(config_path.clone(), Config::from_path(&config_path)?);
                }
                self.configs[&config_path].clone()
            } else {
                Config::default()
            };
            self.directory = Some(DirectorySelection {
                path: parent.to_owned(),
                protected: protected_parent(absolute).map(Path::to_owned),
                config,
            });
        }
        // Quarto intermediates and globs can differ between siblings.
        let directory = self.directory.as_ref().expect("directory was cached");
        let config = &directory.config;
        Ok((!config.excludes_in(absolute, directory.protected.as_deref())).then_some(config))
    }
}

/// Consult the enclosing project before looking inside generated output.
pub(crate) fn should_descend(dir: &Path, explicit: Option<&Config>) -> bool {
    if vcs_dir(dir) {
        return false;
    }
    if !default_excluded_dir(dir) {
        return true;
    }
    let discovered;
    let config = match explicit {
        Some(config) => config,
        None => {
            let Some(path) = discover_format_config_path(dir) else {
                return false;
            };
            // Only prune when we know there is no inclusion. A malformed
            // config is reported when a supported file matches the CLI globs.
            discovered = match Config::from_path(&path) {
                Ok(config) => config,
                Err(_) => return true,
            };
            &discovered
        }
    };
    let Some(IncludePatterns(patterns)) = &config.format.include else {
        return false;
    };
    config
        .protected_prefix(&written_absolute_path(dir))
        .is_some_and(|relative| {
            patterns
                .iter()
                .any(|pattern| pattern.prefix.starts_with(relative))
        })
}

fn quarto_intermediate(path: &Path) -> bool {
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
    {
        return false;
    }
    let html = path.with_extension("");
    html.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("html"))
        && html.with_extension("qmd").is_file()
}

// The empty parent of a top-level file is the config root itself. A
// directory pattern such as */ must match a directory below that root.
fn matches_parent(patterns: &Override, relative: &Path) -> bool {
    relative
        .ancestors()
        .skip(1)
        .filter(|dir| !dir.as_os_str().is_empty())
        .any(|dir| patterns.matched(dir, true).is_whitelist())
}

/// A single pattern must both name the excluded directory and match the file.
/// Combining all patterns into one matcher would let a broad glob like **/*
/// select every sibling of an explicitly included file.
#[derive(Debug)]
pub(super) struct Include {
    prefix: PathBuf,
    matcher: Override,
    directory: bool,
}

// Backslash escapes the next character, including glob metacharacters.
fn literal_component(part: &str) -> Option<String> {
    let mut chars = part.chars();
    let mut literal = String::new();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => literal.push(chars.next()?),
            '*' | '?' | '[' | '{' => return None,
            _ => literal.push(ch),
        }
    }
    Some(literal)
}

impl Include {
    pub(super) fn parse(pattern: &str) -> Result<Self> {
        if pattern.starts_with('!') {
            return Err(YamarkError::new(
                "format.include accepts positive globs only. Use format.exclude to exclude files",
            ));
        }
        let matcher = build_globs(Path::new(""), [pattern])
            .map_err(|err| YamarkError::new(format!("format.include: {err}")))?;
        // Match the parser's treatment of trailing spaces for the literal
        // prefix and directory flag. A backslash can protect the first space.
        let mut pattern = pattern;
        while let Some(prefix) = pattern.strip_suffix(' ') {
            if prefix.bytes().rev().take_while(|&b| b == b'\\').count() % 2 == 1 {
                break;
            }
            pattern = prefix;
        }
        let prefix = pattern
            .trim_start_matches('/')
            .split('/')
            .map_while(literal_component)
            .collect();
        Ok(Self {
            prefix,
            matcher,
            directory: pattern.ends_with('/'),
        })
    }

    fn matches(&self, relative: &Path) -> bool {
        if self.directory {
            matches_parent(&self.matcher, relative)
        } else {
            self.matcher.matched(relative, false).is_whitelist()
        }
    }
}

impl Config {
    // Even an explicit config must be able to name the whole excluded
    // subtree. A config inside _site cannot opt into _site or its children.
    fn protected_prefix<'a>(&self, path: &'a Path) -> Option<&'a Path> {
        if self
            .config_dir
            .as_deref()
            .is_some_and(|base| base.ancestors().any(default_excluded_dir))
        {
            return None;
        }
        self.written_path_below_config_dir(path)
            .filter(|prefix| !prefix.as_os_str().is_empty())
    }

    /// Whether the file should be left untouched by `yamark format`.
    pub fn excludes(&self, path: &Path) -> bool {
        let absolute = written_absolute_path(path);
        in_vcs_dir(&absolute) || self.excludes_in(&absolute, protected_parent(&absolute))
    }

    fn excludes_in(&self, absolute: &Path, parent: Option<&Path>) -> bool {
        let protected = if quarto_intermediate(absolute) {
            Some(absolute)
        } else {
            parent
        };
        if self.format.include.is_none() && self.format.exclude.is_none() {
            return protected.is_some();
        }
        let Some(relative) = self.written_path_below_config_dir(absolute) else {
            return protected.is_some() || self.format.include.is_some();
        };
        if let Some(IncludePatterns(patterns)) = &self.format.include {
            let prefix = match protected {
                Some(dir) => {
                    let Some(prefix) = self.protected_prefix(dir) else {
                        return true;
                    };
                    prefix
                }
                None => Path::new(""),
            };
            if !patterns
                .iter()
                .any(|pattern| pattern.prefix.starts_with(prefix) && pattern.matches(relative))
            {
                return true;
            }
        } else if protected.is_some() {
            return true;
        }
        // A positive match in the exclude list skips a file. A ! exception
        // can undo a file match but cannot reopen an excluded directory.
        self.format
            .exclude
            .as_ref()
            .is_some_and(|ExcludePatterns(exclude)| {
                exclude.matched(relative, false).is_whitelist() || matches_parent(exclude, relative)
            })
    }
}
