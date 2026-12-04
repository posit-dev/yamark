//! Resolve checkout configuration from the incoming Git tree or stage-zero index.
//! Git may invoke smudge before materializing the configuration in the worktree.

use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use super::driver::{native_path, run_with_input};
use super::process::{git_query, git_stdout, git_stdout_bytes};
use crate::config::Config;
use crate::core::document::FileKind;
use crate::diagnostic::{Result, YamarkError};

struct Entry {
    oid: String,
    symlink: bool,
}

/// Git may report a blob but no tree during checkout-index, merges, and
/// cherry-picks. Only use staged settings for a file whose staged blob agrees.
pub(super) struct IndexSnapshot {
    markdown: HashMap<PathBuf, Vec<u8>>,
}

impl IndexSnapshot {
    pub(super) fn load(repo: &Path) -> Result<Self> {
        let records = git_stdout_bytes(repo, ["ls-files", "--stage", "--full-name", "-z"])
            .map_err(YamarkError::new)?;
        let mut markdown = HashMap::new();
        for record in records.split(|&byte| byte == 0).filter(|r| !r.is_empty()) {
            let (filename, [mode, oid, stage]) = entry_fields(record)?;
            if stage != b"0" || !matches!(mode, b"100644" | b"100755") {
                continue;
            }
            // The rest of the index may include paths this OS cannot represent.
            if let Ok(filename) = native_path(filename) {
                let path = Path::new(filename);
                if FileKind::for_path(path) == FileKind::Markdown {
                    markdown.insert(path.to_owned(), oid.to_vec());
                }
            }
        }
        Ok(Self { markdown })
    }

    pub(super) fn matches_blob(&self, path: &Path, blob: &[u8]) -> bool {
        self.markdown.get(path).map(Vec::as_slice) == Some(blob)
    }
}

pub(super) fn config_for_path(repo_root: &Path, tree: &str, path: &Path) -> Result<Config> {
    CheckoutConfigs::default().for_path(repo_root, tree, path)
}

#[derive(Default)]
pub(super) struct CheckoutConfigs {
    directories: HashMap<(String, PathBuf), (PathBuf, Config)>,
}

impl CheckoutConfigs {
    pub(super) fn for_path(&mut self, repo: &Path, tree: &str, path: &Path) -> Result<Config> {
        let path = path.strip_prefix(".").unwrap_or(path);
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
        let (dir, config) = match self.directories.entry(key) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(config_for_directory(repo, tree, parent)?),
        };
        Ok(config.for_relative_path(path.strip_prefix(dir).expect("config is an ancestor")))
    }
}

fn config_for_directory(repo_root: &Path, tree: &str, parent: &Path) -> Result<(PathBuf, Config)> {
    let candidates: Vec<_> = parent
        .ancestors()
        .map(|dir| dir.join("yamark.toml"))
        .collect();
    let Some((config_path, entry)) = nearest_entry(repo_root, tree, &candidates)? else {
        return Ok((PathBuf::new(), Config::default()));
    };
    let bytes = if entry.symlink && !tree.is_empty() {
        tree_symlink_contents(repo_root, tree, &config_path)
    } else {
        blob_contents(repo_root, &config_path, entry)
    }
    .map_err(|err| err.with_path(&config_path))?;
    let input = std::str::from_utf8(&bytes).map_err(|err| {
        YamarkError::new(format!("invalid config encoding: {err}")).with_path(&config_path)
    })?;
    let mut config = Config::from_toml_str(input).map_err(|err| err.with_path(&config_path))?;
    // Git paths start at the worktree root. The nested directory itself may
    // still be absent, or contain a symlink from the checkout being replaced.
    let root = std::fs::canonicalize(repo_root).map_err(|err| YamarkError::new(err.to_string()))?;
    let dir = config_path.parent().expect("a config has a parent");
    config.config_dir = Some(root.join(dir));
    Ok((dir.to_owned(), config))
}

// ls-tree and ls-files --stage emit three ASCII fields, a tab, and the raw path.
fn entry_fields(record: &[u8]) -> Result<(&[u8], [&[u8]; 3])> {
    let tab = record
        .iter()
        .position(|&byte| byte == b'\t')
        .ok_or_else(|| YamarkError::new("invalid Git entry record"))?;
    let mut fields = record[..tab].split(|&byte| byte == b' ');
    let [Some(first), Some(second), Some(third), None] = std::array::from_fn(|_| fields.next())
    else {
        return Err(YamarkError::new("invalid Git entry metadata"));
    };
    Ok((&record[tab + 1..], [first, second, third]))
}

/// Candidates are ordered nearest first. Use literal pathspecs and NUL-delimited
/// Git records so filenames are never treated as globs or display-quoted text.
fn nearest_entry(
    repo: &Path,
    tree: &str,
    candidates: &[PathBuf],
) -> Result<Option<(PathBuf, Entry)>> {
    let mut args = Vec::new();
    if tree.is_empty() {
        args.extend(
            ["--no-literal-pathspecs", "ls-files", "--stage", "-z", "--"].map(OsString::from),
        );
        for path in candidates {
            let mut literal = OsString::from(":(top,literal)");
            literal.push(git_path(path));
            args.push(literal);
            if !candidates
                .iter()
                .any(|other| other != path && other.starts_with(path))
            {
                // An exact directory argument to ls-files would list every
                // tracked descendant. We need only a stage-zero file entry.
                let mut descendants = OsString::from(":(top,exclude,literal)");
                descendants.push(git_path(path));
                descendants.push("/");
                args.push(descendants);
            }
        }
    } else {
        args.extend(
            [
                "--literal-pathspecs",
                "ls-tree",
                "--full-tree",
                "-z",
                "--end-of-options",
                tree,
                "--",
            ]
            .map(OsString::from),
        );
        args.extend(candidates.iter().map(|path| git_path(path)));
    }
    let records = git_stdout_bytes(repo, args).map_err(YamarkError::new)?;
    let mut nearest = None;
    for record in records.split(|&byte| byte == 0).filter(|r| !r.is_empty()) {
        let (filename, [mode, second, third]) = entry_fields(record)?;
        let path =
            Path::new(native_path(filename).map_err(|err| YamarkError::new(err.to_string()))?);
        let Some(rank) = candidates.iter().position(|candidate| candidate == path) else {
            continue;
        };
        let oid = if tree.is_empty() {
            if third != b"0" {
                continue;
            }
            second
        } else {
            third
        };
        if !matches!(mode, b"100644" | b"100755" | b"120000") {
            continue;
        }
        if nearest.as_ref().is_none_or(|(best, _)| rank < *best) {
            let oid = std::str::from_utf8(oid).map_err(|err| YamarkError::new(err.to_string()))?;
            nearest = Some((
                rank,
                Entry {
                    oid: oid.to_owned(),
                    symlink: mode == b"120000",
                },
            ));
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

fn blob_contents(repo: &Path, path: &Path, mut entry: Entry) -> Result<Vec<u8>> {
    // cat-file --follow-symlinks handles tree paths, but :path returns the
    // link blob itself. Resolve staged links exclusively against the index.
    let mut current = path.to_path_buf();
    let mut pending = VecDeque::new();
    let mut links = 0;
    loop {
        let bytes =
            git_stdout_bytes(repo, ["cat-file", "blob", &entry.oid]).map_err(YamarkError::new)?;
        if !entry.symlink {
            return if pending.is_empty() {
                Ok(bytes)
            } else {
                Err(YamarkError::new("config symlink traverses a regular file"))
            };
        }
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
                    // A directory removed by '..' must exist too. Ancestors of
                    // the staged config already have a tracked descendant.
                    if !path.starts_with(&current) {
                        let status = git_query(repo)
                            .args(["--literal-pathspecs", "ls-files", "--error-unmatch", "--"])
                            .arg(git_path(&current))
                            .stdout(Stdio::null())
                            .stderr(Stdio::null())
                            .status()
                            .map_err(|err| YamarkError::new(err.to_string()))?;
                        if !status.success() {
                            return Err(YamarkError::new(
                                "config symlink traverses a missing directory",
                            ));
                        }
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
            if let Some((_, found)) = nearest_entry(repo, "", std::slice::from_ref(&current))? {
                entry = found;
                break;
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
