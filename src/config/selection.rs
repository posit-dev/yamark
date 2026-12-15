//! File selection is shared by directory walks, explicit paths and editor stdin.

use std::path::{Path, PathBuf};

use super::{Config, find_config_above, written_absolute_path};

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
    let nearest = find_config_above(&absolute)?;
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
    let Some(patterns) = &config.format.include else {
        return false;
    };
    config
        .protected_prefix(&written_absolute_path(dir))
        .is_some_and(|relative| patterns.names_directory(relative))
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
        if in_vcs_dir(&absolute) {
            return true;
        }
        let protected = if quarto_intermediate(&absolute) {
            Some(absolute.as_path())
        } else {
            absolute
                .ancestors()
                .skip(1)
                .find(|dir| default_excluded_dir(dir))
        };
        if self.format.include.is_none() && self.format.exclude.is_none() {
            return protected.is_some();
        }
        let Some(relative) = self.written_path_below_config_dir(&absolute) else {
            return protected.is_some() || self.format.include.is_some();
        };
        if let Some(patterns) = &self.format.include {
            let prefix = match protected {
                Some(dir) => {
                    let Some(prefix) = self.protected_prefix(dir) else {
                        return true;
                    };
                    prefix
                }
                None => Path::new(""),
            };
            if !patterns.includes(relative, prefix) {
                return true;
            }
        } else if protected.is_some() {
            return true;
        }
        self.format
            .exclude
            .as_ref()
            .is_some_and(|patterns| patterns.excludes(relative))
    }
}
