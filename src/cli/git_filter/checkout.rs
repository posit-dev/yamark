//! Read filter settings from the worktree and round-trip settings from the tree or index being verified.

use std::collections::{HashMap, VecDeque, hash_map::Entry as Slot};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::{fs, io};

use super::FilterMode;
use super::driver::native_path;
use super::process::{Repository, checked_stdout, entry_fields, git_stdout_bytes, snapshot_query};
use crate::config::Config;
use crate::diagnostic::{Result, YamarkError};

/// Use the same component spelling for Git lookups and bytewise exclusion matching.
pub(super) fn lookup_path(path: &Path) -> PathBuf {
    path.strip_prefix(".")
        .unwrap_or(path)
        .components()
        .collect()
}

mod index;
use index::StagedIndex;

enum Entry {
    File(String),
    Link(String),
    Conflict,
}

/// A path and its nearest configuration, both from the same Git snapshot.
pub(super) struct CheckoutPath<'a> {
    config: &'a Config,
    relative: &'a Path,
}

impl CheckoutPath<'_> {
    pub(super) fn included(self) -> Option<Config> {
        let excluded = self
            .config
            .format
            .exclude
            .as_ref()
            .is_some_and(|patterns| patterns.excludes(self.relative));
        (!excluded).then(|| self.config.for_relative_path(self.relative))
    }
}

type ConfigEntry = Option<(PathBuf, Entry)>;

fn working_config(
    repo: &Path,
    root: &Path,
    candidate: &Path,
    mode: FilterMode,
) -> Result<Option<Config>> {
    let relative = candidate
        .strip_prefix(root)
        .expect("config discovered within worktree");
    let spec = index::config_spelling_spec(relative)?;
    let source = ConfigSource::Working(root, mode);
    let mut regular_oid = None;
    for (tracked, entry) in index::working_entries(repo, spec)? {
        if tracked != relative {
            if !same_directory_entries(root, &tracked, relative)
                .map_err(|err| YamarkError::new(err.to_string()).with_path(candidate))?
            {
                continue;
            }
            if matches!(mode, FilterMode::Clean) {
                return Err(YamarkError::new(format!(
                    "Git records this config with a different spelling. Use git mv to move it to a temporary name, then to {}",
                    git_path(relative).to_string_lossy(),
                )).with_path(git_path(&tracked)));
            }
        }
        if let Entry::File(oid) = entry {
            regular_oid = Some(oid);
        } else if let Entry::Link(oid) = entry
            && !candidate.is_symlink()
            && !super::process::git_bool(repo, "core.symlinks", "true").map_err(YamarkError::new)?
        {
            return linked_config(repo, source, relative, oid)
                .map_err(|err| err.with_path(candidate));
        }
    }
    source.file(repo, relative, relative, regular_oid.as_deref())
}

fn parse_working_config(bytes: &[u8], config_path: &Path) -> Result<Config> {
    let input = std::str::from_utf8(bytes).map_err(|err| {
        YamarkError::new(format!("invalid config encoding: {err}")).with_path(config_path)
    })?;
    Config::from_toml_at(input, config_path)
}

// Two spellings match only if each component names the same directory entry.
// Distinct symlinks can resolve to the same target.
fn same_directory_entries(root: &Path, tracked: &Path, candidate: &Path) -> io::Result<bool> {
    let mut parent = root.to_owned();
    for (stored, local) in tracked.iter().zip(candidate) {
        if stored != local {
            match same_file::is_same_file(parent.join(stored), parent.join(local)) {
                Ok(true) => {}
                Ok(false) => return Ok(false),
                Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
                Err(err) => return Err(err),
            }
            let mut seen = false;
            for entry in std::fs::read_dir(&parent)? {
                let name = entry?.file_name();
                if name == stored || name == local {
                    if seen {
                        return Ok(false);
                    }
                    seen = true;
                }
            }
        }
        parent.push(local);
    }
    Ok(true)
}

pub(super) fn from_git_environment(path: &Path, mode: FilterMode) -> Result<Option<Config>> {
    let repo = Path::new(".");
    let prefix = std::env::var_os("GIT_PREFIX");
    if prefix.as_ref().is_some_and(|prefix| !prefix.is_empty()) {
        // Git has moved from this prefix to the worktree root to run the
        // filter. Plumbing can leave GIT_WORK_TREE relative to its old cwd.
        let root = repo
            .canonicalize()
            .map_err(|err| YamarkError::new(err.to_string()))?;
        return worktree_config(repo, path, Some(&root), mode);
    }
    match super::process::discover_repository(repo).map_err(YamarkError::new)? {
        Repository::Bare => Ok(Some(Config::default())),
        Repository::Outside => worktree_config(repo, path, None, mode),
        Repository::Worktree(root) => {
            // Plumbing started outside the worktree still supplies a Git path.
            // A direct CLI invocation takes a filename relative to its caller.
            let file = if prefix.is_some() {
                root.join(path)
            } else {
                path.to_owned()
            };
            worktree_config(repo, &file, Some(&root), mode)
        }
    }
}

pub(super) fn worktree_config(
    repo: &Path,
    path: &Path,
    root: Option<&Path>,
    mode: FilterMode,
) -> Result<Option<Config>> {
    let Some(candidate) = crate::config::discover_config_within(path, root) else {
        return Ok(Some(Config::default()));
    };
    super::check_config_name(&candidate)?;
    let Some(root) = root else {
        return Ok(Config::from_path(&candidate)?.included_for_path(path));
    };
    let Some(config) = working_config(repo, root, &candidate, mode)? else {
        return Ok(None);
    };
    if (config.format.exclude.is_some() || !config.path_configs.is_empty())
        && let Some(relative) = config.written_path_below_config_dir(path)
    {
        let parent = candidate.parent().expect("config has a parent");
        // During a switch the live index can still describe the outgoing tree.
        if matches!(mode, FilterMode::Clean) {
            let dir = parent.strip_prefix(root).expect("config inside worktree");
            index::check_clean_spelling(repo, &dir.join(&relative))?;
        }
        // Git keeps the recorded case for tracked paths. A direct caller
        // can also name a file through a link, where [paths] follows the
        // target while exclusions still match the written name.
        if !config.path_configs.is_empty()
            && relative.ancestors().any(|p| parent.join(p).is_symlink())
        {
            return Ok(config.included_for_path(path));
        }
        return Ok(CheckoutPath {
            config: &config,
            relative: &relative,
        }
        .included());
    }
    Ok(Some(config))
}

enum VerificationSource<'a> {
    Tree(&'a str),
    Index(StagedIndex),
}

/// Cache only the settings and directories used by this round-trip check.
pub(super) struct CheckoutConfigs<'a> {
    repo: &'a Path,
    source: VerificationSource<'a>,
    directories: HashMap<PathBuf, ConfigEntry>,
    settings: HashMap<PathBuf, Option<Config>>,
    defaults: Config,
}

impl<'a> CheckoutConfigs<'a> {
    pub(super) fn new(repo: &'a Path, source: super::BlobSource<'a>) -> Result<Self> {
        let source = match source {
            super::BlobSource::Tree(tree) => VerificationSource::Tree(tree),
            super::BlobSource::Index => VerificationSource::Index(StagedIndex::open(repo)?),
        };
        Ok(Self {
            repo,
            source,
            directories: HashMap::new(),
            settings: HashMap::new(),
            defaults: Config::default(),
        })
    }

    pub(super) fn for_path<'p>(&'p mut self, path: &'p Path) -> Result<Option<CheckoutPath<'p>>> {
        if path.as_os_str().is_empty()
            || !path
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
        {
            return Err(YamarkError::new(
                "Git checkout requires a repository-relative filename",
            ));
        }
        let parent = path.parent().expect("nonempty relative path");
        let selected = match self.directories.entry(parent.to_owned()) {
            Slot::Occupied(entry) => entry.into_mut(),
            Slot::Vacant(entry) => {
                let candidates: Vec<_> = parent
                    .ancestors()
                    .map(|dir| dir.join("yamark.toml"))
                    .collect();
                let selected = match &self.source {
                    VerificationSource::Tree(tree) => {
                        nearest_tree_entry(self.repo, tree, &candidates)?
                    }
                    VerificationSource::Index(index) => {
                        let mut entries = index.entries(self.repo, &candidates)?;
                        candidates
                            .into_iter()
                            .find_map(|path| entries.remove(&path).map(|e| (path, e)))
                    }
                };
                entry.insert(selected)
            }
        };
        let Some((config_path, entry)) = selected else {
            return Ok(Some(CheckoutPath {
                config: &self.defaults,
                relative: path,
            }));
        };
        let dir = config_path.parent().expect("config has a parent");
        let relative = path.strip_prefix(dir).expect("config is an ancestor");
        let settings = match self.settings.entry(config_path.clone()) {
            Slot::Occupied(slot) => slot.into_mut(),
            Slot::Vacant(slot) => {
                slot.insert(load_config(self.repo, &self.source, config_path, entry)?)
            }
        };
        Ok(settings
            .as_ref()
            .map(|config| CheckoutPath { config, relative }))
    }

    pub(super) fn blob(&self, path: &Path) -> std::result::Result<String, String> {
        let (mut git, source) = match &self.source {
            VerificationSource::Tree(tree) => {
                (snapshot_query(self.repo), super::BlobSource::Tree(tree))
            }
            VerificationSource::Index(index) => {
                (index.command(self.repo), super::BlobSource::Index)
            }
        };
        let bytes = super::process::checked_stdout(
            git.arg("cat-file")
                .arg("blob")
                .arg(source.spec(path))
                .output(),
        )?;
        String::from_utf8(bytes).map_err(|err| format!("git output was not UTF-8: {err}"))
    }
}

fn load_config(
    repo: &Path,
    source: &VerificationSource<'_>,
    config_path: &Path,
    entry: &Entry,
) -> Result<Option<Config>> {
    let source = match source {
        VerificationSource::Index(index) => ConfigSource::Staged(index),
        VerificationSource::Tree(tree) => ConfigSource::Tree(tree),
    };
    match entry {
        Entry::Conflict => Ok(None),
        Entry::File(oid) => source.file(repo, config_path, config_path, Some(oid)),
        Entry::Link(oid) => linked_config(repo, source, config_path, oid.clone()),
    }
    .map_err(|err| err.with_path(config_path))
}

fn tree_records(repo: &Path, tree: &str, candidates: &[PathBuf]) -> Result<Vec<u8>> {
    checked_stdout(
        snapshot_query(repo)
            .args([
                "--literal-pathspecs",
                "ls-tree",
                "--full-tree",
                "-z",
                "--end-of-options",
                tree,
                "--",
            ])
            .args(candidates.iter().map(|path| git_path(path)))
            .output(),
    )
    .map_err(YamarkError::new)
}

fn nearest_tree_entry(
    repo: &Path,
    tree: &str,
    candidates: &[PathBuf],
) -> Result<Option<(PathBuf, Entry)>> {
    let records = tree_records(repo, tree, candidates)?;
    let mut nearest = None;
    for record in records.split(|&byte| byte == 0).filter(|r| !r.is_empty()) {
        let (filename, [mode, _, oid]) = entry_fields(record).map_err(YamarkError::new)?;
        let path =
            Path::new(native_path(filename).map_err(|err| YamarkError::new(err.to_string()))?);
        let Some(rank) = candidates.iter().position(|candidate| candidate == path) else {
            continue;
        };
        let oid = std::str::from_utf8(oid).map_err(|err| YamarkError::new(err.to_string()))?;
        let entry = match mode {
            b"100644" | b"100755" => Entry::File(oid.to_owned()),
            b"120000" => Entry::Link(oid.to_owned()),
            _ => continue,
        };
        if nearest.as_ref().is_none_or(|(best, _)| rank < *best) {
            nearest = Some((rank, entry));
        }
    }
    Ok(nearest.map(|(rank, entry)| (candidates[rank].clone(), entry)))
}

enum ConfigSource<'a> {
    Working(&'a Path, FilterMode),
    Staged(&'a StagedIndex),
    Tree(&'a str),
}

impl ConfigSource<'_> {
    fn read(&self, repo: &Path, file: &Path, oid: Option<&str>) -> Result<Option<Vec<u8>>> {
        match self {
            Self::Working(root, mode) => {
                let path = root.join(file);
                match fs::read(&path) {
                    Ok(bytes) => Ok(Some(bytes)),
                    // During checkout the old target can disappear, become a
                    // directory, or sit under a path that is now a file.
                    Err(err)
                        if matches!(mode, FilterMode::Smudge(_))
                            && (matches!(
                                err.kind(),
                                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                            ) || path.is_dir()) =>
                    {
                        Ok(None)
                    }
                    Err(err) => {
                        Err(YamarkError::new(format!("failed to read config: {err}"))
                            .with_path(path))
                    }
                }
            }
            Self::Staged(_) | Self::Tree(_) => {
                let oid = oid.expect("snapshot file has a blob");
                git_stdout_bytes(repo, ["cat-file", "blob", oid])
                    .map(Some)
                    .map_err(YamarkError::new)
            }
        }
    }

    // Anchor settings beside yamark.toml, even when the file is a link target.
    fn file(
        &self,
        repo: &Path,
        config_path: &Path,
        file: &Path,
        regular_oid: Option<&str>,
    ) -> Result<Option<Config>> {
        let Some(bytes) = self.read(repo, file, regular_oid)? else {
            return Ok(None);
        };
        let Self::Working(root, mode) = self else {
            let text = std::str::from_utf8(&bytes)
                .map_err(|err| YamarkError::new(format!("invalid config encoding: {err}")))?;
            return Config::from_toml_str(text).map(Some);
        };
        let file = root.join(file);
        let config = parse_working_config(&bytes, &root.join(config_path));
        if config.is_err()
            && matches!(mode, FilterMode::Smudge(_))
            && !file.is_symlink()
            && !super::process::git_bool(repo, "core.symlinks", "true").map_err(YamarkError::new)?
        {
            // The incoming bytes may be a link placeholder. Report a TOML error
            // only if Git identifies these same bytes as a regular file.
            let Some(oid) = regular_oid else {
                return Ok(None);
            };
            if bytes
                != git_stdout_bytes(repo, ["cat-file", "blob", oid]).map_err(YamarkError::new)?
            {
                return Ok(None);
            }
        }
        config.map(Some)
    }
}

// Git stores the link mode in the index even when core.symlinks=false makes
// its checkout a plain file. Clean reads both link text and settings locally.
fn linked_config(
    repo: &Path,
    source: ConfigSource,
    path: &Path,
    mut oid: String,
) -> Result<Option<Config>> {
    let worktree = match source {
        ConfigSource::Working(root, _) => Some(root),
        ConfigSource::Staged(_) | ConfigSource::Tree(_) => None,
    };
    let mut current = path.to_path_buf();
    let mut pending = VecDeque::new();
    let mut links = 0;
    loop {
        links += 1;
        if links > 40 {
            return Err(YamarkError::new("too many config symlinks in checkout"));
        }
        let target = if let Some(link) = worktree
            .map(|root| root.join(&current))
            .filter(|link| link.is_symlink())
        {
            fs::read_link(link).map_err(|err| YamarkError::new(err.to_string()))?
        } else {
            let Some(bytes) = source.read(repo, &current, Some(&oid))? else {
                return Ok(None);
            };
            if let ConfigSource::Working(root, FilterMode::Smudge(_)) = source
                && bytes
                    != git_stdout_bytes(repo, ["cat-file", "blob", &oid])
                        .map_err(YamarkError::new)?
            {
                // The outgoing link mode cannot identify different bytes as a
                // pathname. A complete incoming TOML file can be used directly.
                return Ok(if pending.is_empty() {
                    parse_working_config(&bytes, &root.join(path)).ok()
                } else {
                    None
                });
            }
            PathBuf::from(native_path(&bytes).map_err(|err| YamarkError::new(err.to_string()))?)
        };
        // Path::components removes a trailing slash or "/.". Either requires
        // a directory, so it cannot name the final settings file.
        let mut parts = target
            .as_os_str()
            .as_encoded_bytes()
            .rsplit(|&b| std::path::is_separator(char::from(b)));
        if pending.is_empty() && matches!(parts.next(), Some(b"" | b".")) {
            return Err(YamarkError::new(
                "config symlink has no file target in checkout",
            ));
        }
        current.pop();
        for part in target.components().rev() {
            pending.push_front(part.as_os_str().to_owned());
        }
        loop {
            let next = pending
                .pop_front()
                .ok_or_else(|| YamarkError::new("config symlink has no file target in checkout"))?;
            match Path::new(&next).components().next() {
                Some(Component::CurDir) => continue,
                Some(Component::ParentDir) if !current.as_os_str().is_empty() => {
                    // An index represents a directory by its tracked descendants.
                    let exists = match source {
                        ConfigSource::Working(root, _) => root.join(&current).is_dir(),
                        ConfigSource::Staged(index) => index.has_directory(repo, &current)?,
                        ConfigSource::Tree(tree) => {
                            tree_records(repo, tree, std::slice::from_ref(&current))?
                                .starts_with(b"040000 ")
                        }
                    };
                    if !exists {
                        return Err(YamarkError::new(
                            "config symlink traverses a missing directory",
                        ));
                    }
                    current.pop();
                    continue;
                }
                Some(Component::Normal(name)) => current.push(name),
                _ => {
                    return Err(YamarkError::new(
                        "config symlink points outside the checkout",
                    ));
                }
            }
            if worktree.is_some_and(|root| root.join(&current).is_symlink()) {
                break;
            }
            let entry = match source {
                ConfigSource::Working(_, _) => {
                    index::working_entries(repo, index::literal_glob(":(top,glob)", &current)?)?
                        .into_iter()
                        .find(|(name, _)| *name == current)
                        .map(|(_, entry)| entry)
                }
                ConfigSource::Staged(index) => index
                    .entries(repo, std::slice::from_ref(&current))?
                    .remove(&current),
                ConfigSource::Tree(tree) => {
                    nearest_tree_entry(repo, tree, std::slice::from_ref(&current))?
                        .map(|(_, entry)| entry)
                }
            };
            match entry {
                Some(Entry::Conflict) if worktree.is_none() => return Ok(None),
                Some(Entry::File(oid)) if pending.is_empty() => {
                    return source.file(repo, path, &current, Some(&oid));
                }
                Some(Entry::File(_)) => {
                    return Err(YamarkError::new("config symlink traverses a regular file"));
                }
                Some(Entry::Link(next)) => {
                    oid = next;
                    break;
                }
                None | Some(Entry::Conflict) if pending.is_empty() && worktree.is_some() => {
                    return source.file(repo, path, &current, None);
                }
                None | Some(Entry::Conflict) => {}
            }
        }
    }
}

// Git object expressions and literal pathspecs use '/' on Windows as well.
fn git_path(path: &Path) -> OsString {
    let mut out = OsString::new();
    for name in path.iter() {
        if !out.is_empty() {
            out.push("/");
        }
        out.push(name);
    }
    out
}
