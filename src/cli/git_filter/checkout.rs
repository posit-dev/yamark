//! Resolve checkout configuration from the incoming Git tree or stage-zero index.
//! Git may invoke smudge before materializing the configuration in the worktree.

use std::cell::OnceCell;
use std::collections::{BTreeMap, HashMap, VecDeque, hash_map::Entry as Slot};
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use super::driver::{native_path, run_with_input};
use super::process::{
    checked_stdout, entry_fields, git_query, git_stdout, git_stdout_bytes, private_tempdir,
};
use crate::config::Config;
use crate::diagnostic::{Result, YamarkError};

/// Use the same component spelling for Git lookups and bytewise exclusion matching.
pub(super) fn lookup_path(path: &Path) -> PathBuf {
    path.strip_prefix(".")
        .unwrap_or(path)
        .components()
        .collect()
}

struct IndexSnapshot {
    version: IndexVersion,
    entries: BTreeMap<PathBuf, Entry>,
}

#[derive(PartialEq)]
enum IndexVersion {
    Missing,
    Trailer([u8; 32]),
    Unhashed(Vec<u8>),
}

impl IndexVersion {
    fn open(path: &Path) -> io::Result<(Self, Option<File>)> {
        let mut index = match File::open(path) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok((Self::Missing, None)),
            Err(err) => return Err(err),
        };
        // Even an empty index has a 12-byte header and a SHA-1 or SHA-256
        // checksum. Its final 32 bytes include the entire checksum for either.
        let mut trailer = [0; 32];
        index.seek(SeekFrom::End(-32))?;
        index.read_exact(&mut trailer)?;
        if trailer[12..] != [0; 20] {
            return Ok((Self::Trailer(trailer), Some(index)));
        }
        // index.skipHash writes zeroes. Compare those indexes by content so
        // equal sizes and filesystem timestamps cannot conceal an edit.
        index.rewind()?;
        let mut bytes = Vec::new();
        index.read_to_end(&mut bytes)?;
        Ok((Self::Unhashed(bytes), Some(index)))
    }
}

#[derive(Clone)]
enum Entry {
    File(String),
    Link(String),
    Conflict,
}

impl IndexSnapshot {
    fn load(repo: &Path, version: IndexVersion, file: Option<File>) -> Result<Self> {
        let mut entries = BTreeMap::new();
        let Some(mut file) = file else {
            return Ok(Self { version, entries });
        };
        // Git replaces the index atomically. Give it the image whose checksum
        // we read, even if a writer installs another index before this query.
        let scratch = private_tempdir().map_err(|err| YamarkError::new(err.to_string()))?;
        let image = scratch.path().join("index");
        file.rewind()
            .and_then(|()| io::copy(&mut file, &mut File::create(&image)?))
            .map_err(|err| YamarkError::new(err.to_string()))?;
        drop(file);
        // Compared with the empty tree, each staged file is an addition or
        // an unresolved path. Intent-to-add has no content in that tree.
        let empty_tree =
            git_stdout(repo, ["hash-object", "-t", "tree", "--stdin"]).map_err(YamarkError::new)?;
        let records = checked_stdout(
            git_query(repo)
                .env("GIT_INDEX_FILE", image)
                .args([
                    "diff-index",
                    "--cached",
                    "--raw",
                    "--no-abbrev",
                    "--no-renames",
                    "--no-relative",
                    "--ita-invisible-in-index",
                    "-z",
                    empty_tree.trim_end(),
                    "--",
                    ":/",
                ])
                .output(),
        )
        .map_err(YamarkError::new)?;
        let mut fields = records.split(|&byte| byte == 0);
        while let Some(metadata) = fields.next().filter(|record| !record.is_empty()) {
            let name = fields
                .next()
                .ok_or_else(|| YamarkError::new("missing Git index path"))?;
            let Ok(name) = native_path(name) else {
                continue;
            };
            let mut metadata = metadata.split(|&b| b == b' ');
            let [Some(_), Some(mode), Some(_), Some(oid), Some(status), None] =
                std::array::from_fn(|_| metadata.next())
            else {
                return Err(YamarkError::new("invalid Git diff-index record"));
            };
            let oid = std::str::from_utf8(oid).map_err(|err| YamarkError::new(err.to_string()))?;
            let entry = match (status, mode) {
                (b"A", b"100644" | b"100755") => Entry::File(oid.to_owned()),
                (b"A", b"120000") => Entry::Link(oid.to_owned()),
                (b"A", _) => continue,
                (b"U", _) => Entry::Conflict,
                _ => {
                    return Err(YamarkError::new(
                        "unexpected Git diff against the empty tree",
                    ));
                }
            };
            entries.insert(PathBuf::from(name), entry);
        }
        Ok(Self { version, entries })
    }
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

#[derive(Default)]
pub(super) struct CheckoutConfigs {
    directories: HashMap<(String, PathBuf), ConfigEntry>,
    settings: HashMap<(String, PathBuf), Option<Config>>,
    defaults: Config,
    worktree: OnceCell<Option<PathBuf>>,
    index_path: Option<PathBuf>,
    index: Option<IndexSnapshot>,
    delayed_full_worktree: Option<bool>,
}

impl CheckoutConfigs {
    // Keep running Git from the caller's directory: GIT_DIR, GIT_WORK_TREE
    // and GIT_INDEX_FILE may be relative to it. Only file reads use this root.
    pub(super) fn worktree(&self, repo: &Path) -> Result<Option<&Path>> {
        if let Some(root) = self.worktree.get() {
            return Ok(root.as_deref());
        }
        let root = super::process::worktree_root(repo).map_err(YamarkError::new)?;
        Ok(self.worktree.get_or_init(|| root).as_deref())
    }

    fn refresh_index(&mut self, repo: &Path) -> Result<()> {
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
            self.index = Some(IndexSnapshot::load(repo, version, file)?);
            self.directories.retain(|(tree, _), _| !tree.is_empty());
            self.settings.retain(|(tree, _), _| !tree.is_empty());
        }
        Ok(())
    }

    fn staged_blob_matches(&mut self, repo: &Path, path: &Path, blob: &[u8]) -> Result<bool> {
        self.refresh_index(repo)?;
        let index = self.index.as_ref().expect("refreshed index");
        Ok(matches!(index.entries.get(path), Some(Entry::File(oid)) if oid.as_bytes() == blob))
    }

    pub(super) fn begin_delayed_batch(&mut self) {
        self.delayed_full_worktree = None;
    }

    pub(super) fn for_delayed(&mut self, repo: &Path, path: &Path) -> Option<Config> {
        // Git replays before publishing the merged index. A modify/delete
        // conflict can leave perfectly valid TOML from one side on disk.
        self.refresh_index(repo).ok()?;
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
                git_stdout(
                    repo,
                    [
                        "config",
                        "--type=bool",
                        "--default=false",
                        "--get",
                        "core.sparseCheckout",
                    ],
                )
                .is_ok_and(|value| value.trim_end() == "false")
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
                let file = root.join(path);
                if needs_index {
                    self.refresh_index(repo)?;
                    needs_index = false;
                }
                let index = self.index.as_ref().expect("refreshed index");
                if !index.entries.contains_key(&candidate) {
                    return super::worktree_file_config(&file, &local);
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
            self.refresh_index(repo)?;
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
                let config = load_config(repo, tree, &slot.key().1, entry, self.index.as_ref())?;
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
    index: Option<&IndexSnapshot>,
) -> Result<Option<Config>> {
    let bytes = match entry {
        Entry::Conflict => return Ok(None),
        Entry::File(oid) => git_stdout_bytes(repo, ["cat-file", "blob", &oid])
            .map(Some)
            .map_err(YamarkError::new),
        Entry::Link(oid) if tree.is_empty() => {
            index_link_contents(repo, index.expect("staged config"), config_path, &oid)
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

fn index_link_contents<'a>(
    repo: &Path,
    index: &'a IndexSnapshot,
    path: &Path,
    mut oid: &'a str,
) -> Result<Option<Vec<u8>>> {
    let mut current = path.to_path_buf();
    let mut pending = VecDeque::new();
    let mut links = 0;
    loop {
        let bytes = git_stdout_bytes(repo, ["cat-file", "blob", oid]).map_err(YamarkError::new)?;
        links += 1;
        if links > 40 {
            return Err(YamarkError::new("too many config symlinks in checkout"));
        }
        current.pop();
        let target =
            Path::new(native_path(&bytes).map_err(|err| YamarkError::new(err.to_string()))?);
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
                    if !index
                        .entries
                        .range(current.clone()..)
                        .next()
                        .is_some_and(|(path, _)| path.starts_with(&current))
                    {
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
            match index.entries.get(&current) {
                Some(Entry::Conflict) => return Ok(None),
                Some(Entry::File(oid)) if pending.is_empty() => {
                    return git_stdout_bytes(repo, ["cat-file", "blob", oid])
                        .map(Some)
                        .map_err(YamarkError::new);
                }
                Some(Entry::File(_)) => {
                    return Err(YamarkError::new("config symlink traverses a regular file"));
                }
                Some(Entry::Link(next)) => {
                    oid = next;
                    break;
                }
                None => {}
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
