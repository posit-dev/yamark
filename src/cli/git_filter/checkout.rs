//! Read filter settings from the worktree and round-trip settings from the tree or index being verified.

use std::collections::{HashMap, VecDeque, hash_map::Entry as Slot};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::{fs, io};

use super::FilterMode;
use super::driver::{native_path, run_with_input};
use super::process::{Repository, entry_fields, git_stdout, git_stdout_bytes};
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
        if let Entry::Link(oid) = entry
            && !candidate.is_symlink()
            && !super::process::git_bool(repo, "core.symlinks", "true").map_err(YamarkError::new)?
        {
            return linked_config_contents(repo, LinkSource::Working(root), relative, oid)?
                .map(|bytes| {
                    let text = std::str::from_utf8(&bytes)
                        .map_err(|err| YamarkError::new(err.to_string()))?;
                    Config::from_toml_at(text, candidate)
                })
                .transpose()
                .map_err(|err| err.with_path(candidate));
        }
    }
    Config::from_path(candidate).map(Some)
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
            VerificationSource::Tree(tree) => (
                super::process::git_query(self.repo),
                super::BlobSource::Tree(tree),
            ),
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
    let bytes = match entry {
        Entry::Conflict => return Ok(None),
        Entry::File(oid) => git_stdout_bytes(repo, ["cat-file", "blob", oid])
            .map(Some)
            .map_err(YamarkError::new),
        Entry::Link(oid) => match source {
            VerificationSource::Index(index) => {
                linked_config_contents(repo, LinkSource::Staged(index), config_path, oid.clone())
            }
            VerificationSource::Tree(tree) => {
                tree_symlink_contents(repo, tree, config_path).map(Some)
            }
        },
    }
    .map_err(|err| err.with_path(config_path))?;
    let Some(bytes) = bytes else { return Ok(None) };
    let input = std::str::from_utf8(&bytes).map_err(|err| {
        YamarkError::new(format!("invalid config encoding: {err}")).with_path(config_path)
    })?;
    Ok(Some(
        Config::from_toml_str(input).map_err(|err| err.with_path(config_path))?,
    ))
}

fn nearest_tree_entry(
    repo: &Path,
    tree: &str,
    candidates: &[PathBuf],
) -> Result<Option<(PathBuf, Entry)>> {
    let mut args = [
        "--literal-pathspecs",
        "ls-tree",
        "--full-tree",
        "-z",
        "--end-of-options",
        tree,
        "--",
    ]
    .map(OsString::from)
    .to_vec();
    args.extend(candidates.iter().map(|path| git_path(path)));
    let records = git_stdout_bytes(repo, args).map_err(YamarkError::new)?;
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

fn tree_symlink_contents(repo: &Path, tree: &str, path: &Path) -> Result<Vec<u8>> {
    // A tree expression can itself be a subtree, e.g. HEAD:docs. Use its OID
    // before appending the Git path. NUL input also accepts literal newlines.
    let tree = git_stdout(repo, ["rev-parse", "--verify", "--end-of-options", tree])
        .map_err(YamarkError::new)?;
    let mut query = tree.trim_end().as_bytes().to_vec();
    query.push(b':');
    query.extend_from_slice(git_path(path).as_encoded_bytes());
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(repo)
        .args(["cat-file", "--batch=%(objecttype)", "--follow-symlinks"]);
    if query.contains(&b'\n') {
        command.arg("-z");
        query.push(0);
    } else {
        query.push(b'\n');
    }
    let output =
        run_with_input(&mut command, &query).map_err(|err| YamarkError::new(err.to_string()))?;
    if !output.status.success() {
        return Err(YamarkError::new(format!(
            "git cat-file failed with {}",
            output.status
        )));
    }
    if output.stdout.starts_with(b"symlink ") {
        return Err(YamarkError::new(
            "config symlink points outside the checkout",
        ));
    }
    output
        .stdout
        .strip_prefix(b"blob\n")
        .and_then(|data| data.strip_suffix(b"\n"))
        .map(Vec::from)
        .ok_or_else(|| YamarkError::new("config symlink has no file target in checkout"))
}

enum LinkSource<'a> {
    Working(&'a Path),
    Staged(&'a StagedIndex),
}

// Git stores the link mode in the index even when core.symlinks=false makes
// its checkout a plain file. Clean reads both link text and settings locally.
fn linked_config_contents(
    repo: &Path,
    source: LinkSource,
    path: &Path,
    mut oid: String,
) -> Result<Option<Vec<u8>>> {
    let worktree = match source {
        LinkSource::Working(root) => Some(root),
        LinkSource::Staged(_) => None,
    };
    let read = |path: &Path, oid: &str| match worktree {
        Some(root) => fs::read(root.join(path)).map_err(|err| YamarkError::new(err.to_string())),
        None => git_stdout_bytes(repo, ["cat-file", "blob", oid]).map_err(YamarkError::new),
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
            let bytes = read(&current, &oid)?;
            PathBuf::from(native_path(&bytes).map_err(|err| YamarkError::new(err.to_string()))?)
        };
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
                        LinkSource::Working(root) => root.join(&current).is_dir(),
                        LinkSource::Staged(index) => index.has_directory(repo, &current)?,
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
                LinkSource::Working(_) => {
                    index::working_entries(repo, index::literal_glob(":(top,glob)", &current)?)?
                        .into_iter()
                        .find(|(name, _)| *name == current)
                        .map(|(_, entry)| entry)
                }
                LinkSource::Staged(index) => index
                    .entries(repo, std::slice::from_ref(&current))?
                    .remove(&current),
            };
            match entry {
                Some(Entry::Conflict) if worktree.is_none() => return Ok(None),
                Some(Entry::File(oid)) if pending.is_empty() => {
                    return read(&current, &oid).map(Some);
                }
                Some(Entry::File(_)) => {
                    return Err(YamarkError::new("config symlink traverses a regular file"));
                }
                Some(Entry::Link(next)) => {
                    oid = next;
                    break;
                }
                None | Some(Entry::Conflict)
                    if pending.is_empty()
                        && let Some(root) = worktree =>
                {
                    return fs::read(root.join(current))
                        .map(Some)
                        .map_err(|err| YamarkError::new(err.to_string()));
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
