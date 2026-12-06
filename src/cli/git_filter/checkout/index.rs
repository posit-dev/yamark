//! Working filters query Git's live index by name. Staged verification shares
//! one private index across its configuration and document reads.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::super::driver::native_path;
use super::super::process::{
    checked_stdout, entry_fields, git_bool, git_query, git_stdout, git_stdout_bytes, snapshot_query,
};
use super::{Entry, git_path};
use crate::diagnostic::{Result, YamarkError};

pub(super) struct StagedIndex {
    image: tempfile::NamedTempFile,
    empty_tree: String,
}

impl StagedIndex {
    pub(super) fn open(repo: &Path) -> Result<Self> {
        let bytes = git_stdout_bytes(repo, ["rev-parse", "--git-path", "index"])
            .map_err(YamarkError::new)?;
        let path = repo.join(
            native_path(bytes.strip_suffix(b"\n").unwrap_or(&bytes))
                .map_err(|err| YamarkError::new(err.to_string()))?,
        );
        let mut index =
            File::open(&path).map_err(|err| YamarkError::new(err.to_string()).with_path(&path))?;
        // Keep the private image out of worktree scans, including when the
        // caller puts temporary files inside the repository.
        let bytes = git_stdout_bytes(repo, ["rev-parse", "--absolute-git-dir"])
            .map_err(YamarkError::new)?;
        let git_dir = native_path(bytes.strip_suffix(b"\n").unwrap_or(&bytes))
            .map_err(|err| YamarkError::new(err.to_string()))?;
        let mut image = tempfile::NamedTempFile::new_in(git_dir)
            .map_err(|err| YamarkError::new(err.to_string()))?;
        io::copy(&mut index, &mut image).map_err(|err| YamarkError::new(err.to_string()))?;
        let empty_tree =
            git_stdout(repo, ["hash-object", "-t", "tree", "--stdin"]).map_err(YamarkError::new)?;
        Ok(Self { image, empty_tree })
    }

    pub(super) fn command(&self, repo: &Path) -> Command {
        let mut cmd = snapshot_query(repo);
        cmd.env("GIT_INDEX_FILE", self.image.path());
        cmd
    }

    fn diff(&self, repo: &Path) -> Command {
        let mut cmd = self.command(repo);
        // Only staged settings apply here. A draft added with -N has a
        // recorded name but is absent from the tree Git would commit.
        cmd.args([
            "diff-index",
            "--cached",
            "--raw",
            "--no-abbrev",
            "--no-renames",
            "--no-relative",
            "--ita-invisible-in-index",
            "-z",
            self.empty_tree.trim_end(),
        ]);
        cmd
    }

    pub(super) fn has_directory(&self, repo: &Path, path: &Path) -> Result<bool> {
        let mut spec = OsString::from(":(top,literal)");
        spec.push(git_path(path));
        let status = self
            .diff(repo)
            .args(["--quiet", "--"])
            .arg(spec)
            .status()
            .map_err(|err| YamarkError::new(err.to_string()))?;
        match status.code() {
            Some(0) => Ok(false),
            Some(1) => Ok(true),
            _ => Err(YamarkError::new(format!(
                "git diff-index failed with {status}"
            ))),
        }
    }

    pub(super) fn entries(
        &self,
        repo: &Path,
        paths: &[PathBuf],
    ) -> Result<HashMap<PathBuf, Entry>> {
        let mut cmd = self.diff(repo);
        cmd.arg("--");
        for path in paths {
            cmd.arg(literal_glob(":(top,glob)", path)?);
        }
        let records = checked_stdout(cmd.output()).map_err(YamarkError::new)?;
        let mut entries = HashMap::new();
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
            let path = PathBuf::from(name);
            entries.insert(path, entry);
        }
        Ok(entries)
    }
}

// ls-files includes intent-to-add names. They reserve Git's spelling even
// though clean still reads the working file and its link targets from disk.
pub(super) fn working_entries(repo: &Path, spec: OsString) -> Result<Vec<(PathBuf, Entry)>> {
    let records = checked_stdout(
        git_query(repo)
            .args(["ls-files", "--stage", "--full-name", "-z", "--"])
            .arg(spec)
            .output(),
    )
    .map_err(YamarkError::new)?;
    let mut entries = Vec::new();
    for record in records.split(|&b| b == 0).filter(|r| !r.is_empty()) {
        let (name, [mode, oid, stage]) = entry_fields(record).map_err(YamarkError::new)?;
        let Ok(name) = native_path(name) else {
            continue;
        };
        let oid = std::str::from_utf8(oid).map_err(|err| YamarkError::new(err.to_string()))?;
        let entry = match (stage, mode) {
            (b"0", b"120000") => Entry::Link(oid.to_owned()),
            (b"0", b"100644" | b"100755") => Entry::File(oid.to_owned()),
            (b"0", _) => continue,
            _ => Entry::Conflict,
        };
        entries.push((PathBuf::from(name), entry));
    }
    Ok(entries)
}

pub(super) fn config_spelling_spec(candidate: &Path) -> Result<OsString> {
    // Git folds only ASCII. Match one directory level per component and
    // let the worktree identify aliases for the non-ASCII names.
    let mut spec = OsString::from(":(top,icase,glob)");
    for part in candidate.parent().expect("config has a parent") {
        if part.as_encoded_bytes().is_ascii() {
            // Wildmatch compares a backslash-escaped byte to folded input.
            spec.push(literal_glob("", Path::new(&part.to_ascii_lowercase()))?);
        } else {
            spec.push("*");
        }
        spec.push("/");
    }
    spec.push("\\yamark.toml");
    Ok(spec)
}

pub(super) fn check_clean_spelling(repo: &Path, path: &Path) -> Result<()> {
    if !git_bool(repo, "core.ignoreCase", "false").map_err(YamarkError::new)? {
        return Ok(());
    }
    let dir = path.parent().expect("Markdown path has a parent");
    let folded = PathBuf::from(path.as_os_str().to_ascii_lowercase());
    let spec = literal_glob(":(top,icase,glob)", &folded)?;
    let entries = working_entries(repo, spec)?;
    if entries.iter().any(|(name, _)| name == path) {
        return Ok(());
    }
    if let Some((stored, _)) = entries.first() {
        return Err(if stored.parent() == Some(dir) {
            spelling_error(path, "file")
        } else {
            spelling_error(dir, "directory")
        });
    }

    // For a new file Git may reuse the spelling of a tracked parent.
    for ancestor in dir.ancestors().filter(|dir| !dir.as_os_str().is_empty()) {
        let mut folded = OsString::from(":(top,icase,literal)");
        folded.push(git_path(ancestor));
        let mut exact = OsString::from(":(top,exclude,literal)");
        exact.push(git_path(ancestor));
        let names = checked_stdout(
            git_query(repo)
                .args(["ls-files", "-z", "--"])
                .args([folded, exact])
                .output(),
        )
        .map_err(YamarkError::new)?;
        if !names.is_empty() {
            return Err(spelling_error(ancestor, "directory"));
        }
    }
    Ok(())
}

fn spelling_error(path: &Path, kind: &str) -> YamarkError {
    YamarkError::new(format!("Git records this {kind} with a different spelling. Use git mv to record the case-only rename through a temporary name")).with_path(git_path(path))
}

// Git recurses for a literal pathspec naming a directory. Escaping the first
// byte of the basename forces wildmatch to match the complete index pathname.
pub(super) fn literal_glob(magic: &str, path: &Path) -> Result<OsString> {
    let name = git_path(path);
    let bytes = name.as_encoded_bytes();
    let basename = bytes.iter().rposition(|&b| b == b'/').map_or(0, |i| i + 1);
    let mut spec = magic.as_bytes().to_vec();
    for (i, &byte) in bytes.iter().enumerate() {
        if i == basename || matches!(byte, b'[' | b'*' | b'?' | b'\\') {
            spec.push(b'\\');
        }
        spec.push(byte);
    }
    native_path(&spec)
        .map(|s| s.to_owned())
        .map_err(|err| YamarkError::new(err.to_string()))
}
