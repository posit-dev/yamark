//! Resolve checkout configuration from the incoming Git tree or stage-zero index.
//! Git may invoke smudge before materializing the configuration in the worktree.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use super::driver::{native_path, run_with_input};
use super::process::{entry_fields, git_stdout, git_stdout_bytes};
use crate::config::Config;
use crate::diagnostic::{Result, YamarkError};

/// Git accepts `./file` as a filter pathname but stores `file` in trees and the index.
pub(super) fn lookup_path(path: &Path) -> &Path {
    path.strip_prefix(".").unwrap_or(path)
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
    fn read(path: &Path) -> io::Result<Self> {
        let mut index = match File::open(path) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Self::Missing),
            Err(err) => return Err(err),
        };
        // Even an empty index has a 12-byte header and a SHA-1 or SHA-256
        // checksum. Its final 32 bytes include the entire checksum for either.
        let mut trailer = [0; 32];
        index.seek(SeekFrom::End(-32))?;
        index.read_exact(&mut trailer)?;
        if trailer[12..] != [0; 20] {
            return Ok(Self::Trailer(trailer));
        }
        // index.skipHash writes zeroes. Compare those indexes by content so
        // equal sizes and filesystem timestamps cannot conceal an edit.
        index.rewind()?;
        let mut bytes = Vec::new();
        index.read_to_end(&mut bytes)?;
        Ok(Self::Unhashed(bytes))
    }
}

#[derive(Clone)]
enum Entry {
    File(String),
    Link(String),
    Conflict,
}

impl IndexSnapshot {
    fn load(repo: &Path, version: IndexVersion) -> Result<Self> {
        let records = git_stdout_bytes(repo, ["ls-files", "--stage", "--full-name", "-z"])
            .map_err(YamarkError::new)?;
        let mut entries = BTreeMap::new();
        for record in records.split(|&byte| byte == 0).filter(|r| !r.is_empty()) {
            let (name, [mode, oid, stage]) = entry_fields(record).map_err(YamarkError::new)?;
            let Ok(name) = native_path(name) else {
                continue;
            };
            let oid = std::str::from_utf8(oid).map_err(|err| YamarkError::new(err.to_string()))?;
            let entry = match (stage, mode) {
                (b"0", b"100644" | b"100755") => Entry::File(oid.to_owned()),
                (b"0", b"120000") => Entry::Link(oid.to_owned()),
                (b"0", _) => continue,
                _ => Entry::Conflict,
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
    tracked_dir: Option<&'a Path>,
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

type DirectoryConfig = Option<(PathBuf, Config)>;

#[derive(Default)]
pub(super) struct CheckoutConfigs {
    directories: HashMap<(String, PathBuf), DirectoryConfig>,
    index_path: Option<PathBuf>,
    index: Option<IndexSnapshot>,
}

impl CheckoutConfigs {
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
        // Close the handle before invoking Git. An open index can prevent
        // another process from replacing it on Windows.
        let version = IndexVersion::read(index_path)
            .map_err(|err| YamarkError::new(err.to_string()).with_path(index_path))?;
        if self
            .index
            .as_ref()
            .is_none_or(|index| index.version != version)
        {
            self.index = Some(IndexSnapshot::load(repo, version)?);
            self.directories.retain(|(tree, _), _| !tree.is_empty());
        }
        Ok(())
    }

    pub(super) fn for_staged_blob<'a>(
        &'a mut self,
        repo: &Path,
        path: &'a Path,
        blob: Option<&[u8]>,
    ) -> Result<Option<CheckoutPath<'a>>> {
        if let Some(blob) = blob
            && self.staged_blob_matches(repo, path, blob)?
        {
            self.for_selected_source(repo, "", path)
        } else {
            Ok(None)
        }
    }

    pub(super) fn staged_blob_matches(
        &mut self,
        repo: &Path,
        path: &Path,
        blob: &[u8],
    ) -> Result<bool> {
        self.refresh_index(repo)?;
        let index = self.index.as_ref().expect("refreshed index");
        Ok(matches!(index.entries.get(path), Some(Entry::File(oid)) if oid.as_bytes() == blob))
    }

    pub(super) fn for_smudge(
        &mut self,
        repo: &Path,
        tree: &str,
        path: &Path,
        blob: Option<&[u8]>,
    ) -> Result<Option<Config>> {
        let snapshot = if tree.is_empty() {
            self.for_staged_blob(repo, path, blob)?
        } else {
            self.for_path(repo, tree, path)?
        };
        let Some(snapshot) = snapshot else {
            return Ok(None);
        };
        let tracked_dir = snapshot.tracked_dir.map(Path::to_owned);
        let settings = snapshot.included();
        // Personal configurations can live outside Git. A tracked config in
        // the old worktree must never masquerade as a local override.
        for dir in path
            .ancestors()
            .skip(1)
            .take_while(|dir| Some(*dir) != tracked_dir.as_deref())
        {
            let candidate = dir.join("yamark.toml");
            let local = repo.join(&candidate);
            if local.is_file() {
                self.refresh_index(repo)?;
                let index = self.index.as_ref().expect("refreshed index");
                if !index.entries.contains_key(&candidate) {
                    return super::worktree_file_config(&repo.join(path), &local);
                }
            }
        }
        Ok(settings)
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
        self.for_selected_source(repo, tree, path)
    }

    fn for_selected_source<'a>(
        &'a mut self,
        repo: &Path,
        tree: &str,
        path: &'a Path,
    ) -> Result<Option<CheckoutPath<'a>>> {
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
        use std::collections::hash_map::Entry;
        let base = match self.directories.entry(key) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(config_for_directory(
                repo,
                tree,
                parent,
                self.index.as_ref(),
            )?),
        };
        Ok(base.as_ref().map(|(config_path, config)| {
            let tracked_dir = config_path.parent();
            CheckoutPath {
                relative: path
                    .strip_prefix(tracked_dir.unwrap_or(Path::new("")))
                    .expect("config is an ancestor"),
                config,
                tracked_dir,
            }
        }))
    }
}

fn config_for_directory(
    repo: &Path,
    tree: &str,
    parent: &Path,
    index: Option<&IndexSnapshot>,
) -> Result<DirectoryConfig> {
    let mut candidates = parent.ancestors().map(|dir| dir.join("yamark.toml"));
    let selected = if tree.is_empty() {
        let index = index.expect("staged configuration needs an index snapshot");
        candidates.find_map(|path| index.entries.get(&path).cloned().map(|entry| (path, entry)))
    } else {
        nearest_tree_entry(repo, tree, &candidates.collect::<Vec<_>>())?
    };
    let Some((config_path, entry)) = selected else {
        return Ok(Some((PathBuf::new(), Config::default())));
    };
    let bytes = match entry {
        Entry::Conflict => return Ok(None),
        Entry::File(oid) => git_stdout_bytes(repo, ["cat-file", "blob", &oid])
            .map(Some)
            .map_err(YamarkError::new),
        Entry::Link(oid) if tree.is_empty() => {
            index_link_contents(repo, index.expect("staged config"), &config_path, &oid)
        }
        Entry::Link(_) => tree_symlink_contents(repo, tree, &config_path).map(Some),
    }
    .map_err(|err| err.with_path(&config_path))?;
    let Some(bytes) = bytes else { return Ok(None) };
    let input = std::str::from_utf8(&bytes).map_err(|err| {
        YamarkError::new(format!("invalid config encoding: {err}")).with_path(&config_path)
    })?;
    let config = Config::from_toml_str(input).map_err(|err| err.with_path(&config_path))?;
    Ok(Some((config_path, config)))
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
