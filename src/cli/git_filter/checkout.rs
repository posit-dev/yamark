//! Resolve checkout configuration from the incoming Git tree or stage-zero index.
//! Git may invoke smudge before materializing the configuration in the worktree.

use std::cell::OnceCell;
use std::collections::{HashMap, VecDeque, hash_map::Entry as Slot};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::{fs, io};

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
use index::{IndexSnapshot, IndexVersion};

#[derive(Clone)]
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

impl IndexSnapshot {
    fn working_config(
        &mut self,
        repo: &Path,
        root: &Path,
        candidate: &Path,
    ) -> Result<Option<Config>> {
        let relative = candidate
            .strip_prefix(root)
            .expect("config discovered within worktree");
        let Some(tracked) = self.tracked_config_path(repo, root, relative)? else {
            return Config::from_path(candidate).map(Some);
        };
        if tracked != relative {
            return Err(YamarkError::new(format!(
                "Git records this config with a different spelling. Use git mv to move it to a temporary name, then to {}",
                git_path(relative).to_string_lossy(),
            )).with_path(git_path(&tracked)));
        }
        if !candidate.is_symlink()
            && let Some(Entry::Link(oid)) = self.link_entry(repo, relative)?
            && !super::process::git_bool(repo, "core.symlinks", "true").map_err(YamarkError::new)?
        {
            return linked_config_contents(repo, self, relative, oid, Some(root))?
                .map(|bytes| {
                    let text = std::str::from_utf8(&bytes)
                        .map_err(|err| YamarkError::new(err.to_string()))?;
                    Config::from_toml_at(text, candidate)
                })
                .transpose()
                .map_err(|err| err.with_path(candidate));
        }
        Config::from_path(candidate).map(Some)
    }

    fn tracked_config_path(
        &mut self,
        repo: &Path,
        root: &Path,
        candidate: &Path,
    ) -> Result<Option<PathBuf>> {
        if self.entries.contains_key(candidate) {
            return Ok(Some(candidate.to_owned()));
        }
        for tracked in self.config_spellings(repo, candidate)? {
            if same_directory_entries(root, tracked, candidate)
                .map_err(|err| YamarkError::new(err.to_string()).with_path(root.join(candidate)))?
            {
                return Ok(Some(tracked.clone()));
            }
        }
        Ok(None)
    }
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

#[derive(Default)]
pub(super) struct CheckoutConfigs {
    directories: HashMap<(String, PathBuf), ConfigEntry>,
    settings: HashMap<(String, PathBuf), Option<Config>>,
    defaults: Config,
    repository: OnceCell<Repository>,
    index_path: Option<PathBuf>,
    index: Option<IndexSnapshot>,
    delayed_full_worktree: Option<bool>,
}

impl CheckoutConfigs {
    // Keep running Git from the caller's directory: GIT_DIR, GIT_WORK_TREE
    // and GIT_INDEX_FILE may be relative to it. Only file reads use this root.
    fn repository(&self, repo: &Path) -> Result<&Repository> {
        if let Some(found) = self.repository.get() {
            return Ok(found);
        }
        let found = super::process::discover_repository(repo).map_err(YamarkError::new)?;
        Ok(self.repository.get_or_init(|| found))
    }

    fn worktree(&self, repo: &Path) -> Result<Option<&Path>> {
        Ok(self.repository(repo)?.root())
    }

    fn index_snapshot(&mut self, repo: &Path) -> Result<&mut IndexSnapshot> {
        let index_path = match &self.index_path {
            Some(path) => path,
            None => {
                let bytes = git_stdout_bytes(repo, ["rev-parse", "--git-path", "index"])
                    .map_err(YamarkError::new)?;
                let path = native_path(bytes.strip_suffix(b"\n").unwrap_or(&bytes))
                    .map_err(|err| YamarkError::new(err.to_string()))?;
                self.index_path.insert(repo.join(path))
            }
        };
        let (version, file) = IndexVersion::open(index_path)
            .map_err(|err| YamarkError::new(err.to_string()).with_path(index_path))?;
        if self
            .index
            .as_ref()
            .is_none_or(|index| index.version != version)
        {
            self.index = Some(IndexSnapshot::load(
                repo,
                self.worktree(repo)?,
                version,
                file,
            )?);
            self.directories.retain(|(tree, _), _| !tree.is_empty());
            self.settings.retain(|(tree, _), _| !tree.is_empty());
        }
        Ok(self.index.as_mut().expect("refreshed index"))
    }

    fn refresh_index(&mut self, repo: &Path, path: &Path) -> Result<()> {
        self.index_snapshot(repo)?.prepare(repo, path)
    }

    pub(super) fn for_clean(&mut self, repo: &Path, path: &Path) -> Result<Option<Config>> {
        match self.repository(repo)? {
            Repository::Bare => Ok(Some(Config::default())),
            Repository::Outside => self.worktree_config(repo, &repo.join(path), None),
            Repository::Worktree(root) => {
                let root = root.clone();
                self.worktree_config(repo, &root.join(path), Some(&root))
            }
        }
    }

    pub(super) fn worktree_config(
        &mut self,
        repo: &Path,
        path: &Path,
        root: Option<&Path>,
    ) -> Result<Option<Config>> {
        let Some(candidate) = crate::config::discover_config_within(path, root) else {
            return Ok(Some(Config::default()));
        };
        super::check_config_name(&candidate)?;
        let Some(root) = root else {
            return Ok(Config::from_path(&candidate)?.included_for_path(path));
        };
        let index = self.index_snapshot(repo)?;
        let Some(config) = index.working_config(repo, root, &candidate)? else {
            return Ok(None);
        };
        if (config.format.exclude.is_some() || !config.path_configs.is_empty())
            && let Some(relative) = config.written_path_below_config_dir(path)
        {
            let dir = candidate
                .parent()
                .expect("config has a parent")
                .strip_prefix(root)
                .expect("config inside worktree");
            index.check_clean_spelling(repo, &dir.join(&relative))?;
            return Ok(CheckoutPath {
                config: &config,
                relative: &relative,
            }
            .included());
        }
        Ok(Some(config))
    }

    fn staged_blob_matches(&mut self, repo: &Path, path: &Path, blob: &[u8]) -> Result<bool> {
        self.refresh_index(repo, path)?;
        let index = self.index.as_ref().expect("refreshed index");
        Ok(matches!(index.entries.get(path), Some(Entry::File(oid)) if oid.as_bytes() == blob))
    }

    pub(super) fn begin_delayed_batch(&mut self) {
        self.delayed_full_worktree = None;
    }

    pub(super) fn for_delayed(&mut self, repo: &Path, path: &Path) -> Option<Config> {
        // Git replays before publishing the merged index. A modify/delete
        // conflict can leave perfectly valid TOML from one side on disk.
        self.refresh_index(repo, path).ok()?;
        if self.nearest_config(repo, "", path).ok()?.is_some() {
            return None;
        }
        let root = self.worktree(repo).ok()??;
        for dir in path.parent()?.ancestors() {
            match root.join(dir).join("yamark.toml").symlink_metadata() {
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                _ => return None,
            }
        }
        // A sparse checkout can omit even a newly added config. Only a full
        // checkout can establish absence after Git has materialized the files.
        self.delayed_full_worktree
            .get_or_insert_with(|| {
                super::process::git_bool(repo, "core.sparseCheckout", "false") == Ok(false)
            })
            .then(Config::default)
    }

    /// For a treeless smudge the blob and its config must come from the same index read.
    pub(super) fn for_smudge(
        &mut self,
        repo: &Path,
        tree: &str,
        path: &Path,
        blob: Option<&[u8]>,
    ) -> Result<Option<Config>> {
        if tree.is_empty() {
            let Some(blob) = blob else { return Ok(None) };
            if !self.staged_blob_matches(repo, path, blob)? {
                return Ok(None);
            }
        }
        let selected = self.nearest_config(repo, tree, path)?;
        let tracked_dir = selected.as_ref().and_then(|(path, _)| path.parent());
        // Personal configurations can live outside Git. A tracked config in
        // the old worktree must never masquerade as a local override.
        let mut needs_index = !tree.is_empty();
        for dir in path
            .ancestors()
            .skip(1)
            .take_while(|dir| Some(*dir) != tracked_dir)
        {
            let candidate = dir.join("yamark.toml");
            let Some(root) = self.worktree(repo)? else {
                break;
            };
            let local = root.join(&candidate);
            if local.is_file() {
                let root = root.to_owned();
                if needs_index {
                    self.refresh_index(repo, path)?;
                    needs_index = false;
                }
                let index = self.index.as_mut().expect("refreshed index");
                if index
                    .tracked_config_path(repo, &root, &candidate)?
                    .is_none()
                {
                    super::check_config_name(&local)?;
                    let config = Config::from_path(&local)?;
                    return Ok(CheckoutPath {
                        config: &config,
                        relative: path.strip_prefix(dir).expect("config is an ancestor"),
                    }
                    .included());
                }
            }
        }
        Ok(self
            .load_selected(repo, tree, path, selected)?
            .and_then(CheckoutPath::included))
    }

    pub(super) fn for_path<'a>(
        &'a mut self,
        repo: &Path,
        tree: &str,
        path: &'a Path,
    ) -> Result<Option<CheckoutPath<'a>>> {
        if tree.is_empty() {
            self.refresh_index(repo, path)?;
        }
        let selected = self.nearest_config(repo, tree, path)?;
        self.load_selected(repo, tree, path, selected)
    }

    fn nearest_config(&mut self, repo: &Path, tree: &str, path: &Path) -> Result<ConfigEntry> {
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
        let key = (tree.to_owned(), parent.to_owned());
        let entry = match self.directories.entry(key) {
            Slot::Occupied(entry) => entry.into_mut(),
            Slot::Vacant(entry) => {
                let mut candidates = parent.ancestors().map(|dir| dir.join("yamark.toml"));
                let selected = if tree.is_empty() {
                    let index = self
                        .index
                        .as_ref()
                        .expect("staged configuration needs an index snapshot");
                    candidates.find_map(|path| {
                        index.entries.get(&path).cloned().map(|entry| (path, entry))
                    })
                } else {
                    nearest_tree_entry(repo, tree, &candidates.collect::<Vec<_>>())?
                };
                entry.insert(selected)
            }
        };
        Ok(entry.clone())
    }

    fn load_selected<'a>(
        &'a mut self,
        repo: &Path,
        tree: &str,
        path: &'a Path,
        selected: ConfigEntry,
    ) -> Result<Option<CheckoutPath<'a>>> {
        let Some((config_path, entry)) = selected else {
            return Ok(Some(CheckoutPath {
                config: &self.defaults,
                relative: path,
            }));
        };
        let dir = config_path.parent().expect("config has a parent");
        let relative = path.strip_prefix(dir).expect("config is an ancestor");
        let settings = match self.settings.entry((tree.to_owned(), config_path)) {
            Slot::Occupied(slot) => slot.into_mut(),
            Slot::Vacant(slot) => {
                let config = load_config(repo, tree, &slot.key().1, entry, self.index.as_mut())?;
                slot.insert(config)
            }
        };
        Ok(settings
            .as_ref()
            .map(|config| CheckoutPath { config, relative }))
    }
}

fn load_config(
    repo: &Path,
    tree: &str,
    config_path: &Path,
    entry: Entry,
    index: Option<&mut IndexSnapshot>,
) -> Result<Option<Config>> {
    let bytes = match entry {
        Entry::Conflict => return Ok(None),
        Entry::File(oid) => git_stdout_bytes(repo, ["cat-file", "blob", &oid])
            .map(Some)
            .map_err(YamarkError::new),
        Entry::Link(oid) if tree.is_empty() => {
            linked_config_contents(repo, index.expect("staged config"), config_path, oid, None)
        }
        Entry::Link(_) => tree_symlink_contents(repo, tree, config_path).map(Some),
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

// Git stores the link mode in the index even when core.symlinks=false makes
// its checkout a plain file. Clean reads both link text and settings locally.
fn linked_config_contents(
    repo: &Path,
    index: &mut IndexSnapshot,
    path: &Path,
    mut oid: String,
    worktree: Option<&Path>,
) -> Result<Option<Vec<u8>>> {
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
                    let exists = match worktree {
                        Some(root) => root.join(&current).is_dir(),
                        None => index.has_directory(repo, &current)?,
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
            match index.link_entry(repo, &current)? {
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
