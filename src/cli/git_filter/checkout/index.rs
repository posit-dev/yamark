//! Query just the paths needed for checkout from one stable Git index image.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Command;

use super::super::driver::native_path;
use super::super::process::{checked_stdout, git_bool, git_query, git_stdout, git_stdout_bytes};
use super::{Entry, git_path};
use crate::diagnostic::{Result, YamarkError};

pub(super) struct IndexSnapshot {
    pub(super) version: IndexVersion,
    image: Option<(tempfile::NamedTempFile, String)>,
    pub(super) entries: HashMap<PathBuf, Entry>,
    clean_names: HashMap<PathBuf, HashMap<OsString, OsString>>,
    ignore_case: Option<bool>,
    config_spellings: HashMap<OsString, Vec<PathBuf>>,
    covered: HashMap<PathBuf, Coverage>,
}

enum Coverage {
    One(PathBuf),
    MarkdownSiblings,
}

#[derive(PartialEq)]
pub(super) enum IndexVersion {
    Missing,
    Trailer([u8; 32]),
    Unhashed(Vec<u8>),
}

impl IndexVersion {
    pub(super) fn open(path: &Path) -> io::Result<(Self, Option<File>)> {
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

impl IndexSnapshot {
    pub(super) fn load(
        repo: &Path,
        root: Option<&Path>,
        version: IndexVersion,
        file: Option<File>,
    ) -> Result<Self> {
        let image = if let Some(mut file) = file {
            // Git replaces the index atomically. Query the image whose checksum we read.
            // Git may scan untracked paths while the clean filter still holds this image.
            let mut dir = std::env::temp_dir()
                .canonicalize()
                .map_err(|err| YamarkError::new(err.to_string()))?;
            if root.is_some_and(|root| dir.starts_with(root)) {
                let git_dir = git_stdout_bytes(repo, ["rev-parse", "--absolute-git-dir"])
                    .map_err(YamarkError::new)?;
                dir = native_path(git_dir.strip_suffix(b"\n").unwrap_or(&git_dir))
                    .map_err(|err| YamarkError::new(err.to_string()))?
                    .into();
            }
            let mut scratch = tempfile::NamedTempFile::new_in(dir)
                .map_err(|err| YamarkError::new(err.to_string()))?;
            file.rewind()
                .and_then(|()| io::copy(&mut file, &mut scratch))
                .map_err(|err| YamarkError::new(err.to_string()))?;
            let empty_tree = git_stdout(repo, ["hash-object", "-t", "tree", "--stdin"])
                .map_err(YamarkError::new)?;
            Some((scratch, empty_tree))
        } else {
            None
        };
        Ok(Self {
            version,
            image,
            entries: HashMap::new(),
            clean_names: HashMap::new(),
            ignore_case: None,
            config_spellings: HashMap::new(),
            covered: HashMap::new(),
        })
    }

    pub(super) fn prepare(&mut self, repo: &Path, path: &Path) -> Result<()> {
        let Some(dir) = path.parent() else {
            return Ok(());
        };
        let mut specs = Vec::new();
        // A preview needs one file. Once a checkout requests a second sibling,
        // fetch the remaining Markdown entries in this directory in one call.
        let coverage = match self.covered.get(dir) {
            None => {
                specs.push(literal_glob(":(top,glob)", path)?);
                for parent in dir.ancestors() {
                    specs.push(literal_glob(":(top,glob)", &parent.join("yamark.toml"))?);
                }
                Coverage::One(path.to_owned())
            }
            Some(Coverage::One(first)) if first != path => {
                specs.extend(markdown_siblings(dir)?);
                Coverage::MarkdownSiblings
            }
            _ => return Ok(()),
        };
        self.read_entries(repo, specs)?;
        self.covered.insert(dir.to_owned(), coverage);
        Ok(())
    }

    pub(super) fn check_clean_spelling(&mut self, repo: &Path, path: &Path) -> Result<()> {
        let Some((image, _)) = &self.image else {
            return Ok(());
        };
        let ignore_case = match self.ignore_case {
            Some(value) => value,
            None => *self
                .ignore_case
                .insert(git_bool(repo, "core.ignoreCase", "false").map_err(YamarkError::new)?),
        };
        if !ignore_case {
            return Ok(());
        }
        let dir = path.parent().expect("Markdown path has a parent");
        let name = path.file_name().expect("Markdown path has a name");
        if !self.clean_names.contains_key(dir) {
            // Git reuses the spelling of even a partially tracked parent when
            // adding a new file. Ask only whether an alternate spelling exists.
            for ancestor in dir.ancestors().filter(|p| !p.as_os_str().is_empty()) {
                let mut folded = OsString::from(":(top,icase,literal)");
                folded.push(git_path(ancestor));
                let mut exact = OsString::from(":(top,exclude,literal)");
                exact.push(git_path(ancestor));
                if self.has_matches(
                    repo,
                    ["--ita-visible-in-index".into(), "--".into(), folded, exact],
                )? {
                    return Err(spelling_error(ancestor, "directory"));
                }
            }
            let mut cmd = git_query(repo);
            cmd.env("GIT_INDEX_FILE", image.path())
                .args(["ls-files", "--full-name", "-z", "--"]);
            let output = checked_stdout(cmd.args(markdown_siblings(dir)?).output())
                .map_err(YamarkError::new)?;
            let mut names = HashMap::new();
            for record in output
                .split(|&byte| byte == 0)
                .filter(|name| !name.is_empty())
            {
                let path = Path::new(
                    native_path(record).map_err(|err| YamarkError::new(err.to_string()))?,
                );
                let name = path.file_name().expect("index record has a name");
                names.insert(name.to_ascii_lowercase(), name.to_owned());
            }
            self.clean_names.insert(dir.to_owned(), names);
        }
        if self.clean_names[dir]
            .get(&name.to_ascii_lowercase())
            .is_some_and(|stored| stored != name)
        {
            return Err(spelling_error(path, "file"));
        }
        Ok(())
    }

    pub(super) fn config_spellings(&mut self, repo: &Path, candidate: &Path) -> Result<&[PathBuf]> {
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
        if !self.config_spellings.contains_key(&spec) {
            let Some(mut cmd) = self.diff(repo) else {
                return Ok(&[]);
            };
            let names = checked_stdout(cmd.args(["--name-only", "--"]).arg(&spec).output())
                .map_err(YamarkError::new)?;
            let paths = names
                .split(|&b| b == 0)
                .filter(|name| !name.is_empty())
                .filter_map(|name| native_path(name).ok().map(PathBuf::from))
                .collect();
            self.config_spellings.insert(spec.clone(), paths);
        }
        Ok(&self.config_spellings[&spec])
    }

    fn diff(&self, repo: &Path) -> Option<Command> {
        let (image, empty_tree) = self.image.as_ref()?;
        let mut cmd = git_query(repo);
        // Against the empty tree every staged entry is added or unresolved.
        // Intent-to-add entries are absent from this comparison.
        cmd.env("GIT_INDEX_FILE", image.path()).args([
            "diff-index",
            "--cached",
            "--raw",
            "--no-abbrev",
            "--no-renames",
            "--no-relative",
            "--ita-invisible-in-index",
            "-z",
            empty_tree.trim_end(),
        ]);
        Some(cmd)
    }

    pub(super) fn has_directory(&self, repo: &Path, path: &Path) -> Result<bool> {
        let mut spec = OsString::from(":(top,literal)");
        spec.push(git_path(path));
        self.has_matches(repo, ["--".into(), spec])
    }

    fn has_matches(&self, repo: &Path, args: impl IntoIterator<Item = OsString>) -> Result<bool> {
        let Some(mut cmd) = self.diff(repo) else {
            return Ok(false);
        };
        let status = cmd
            .arg("--quiet")
            .args(args)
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

    pub(super) fn link_entry(&mut self, repo: &Path, path: &Path) -> Result<Option<Entry>> {
        if !self.entries.contains_key(path) {
            self.read_entries(repo, vec![literal_glob(":(top,glob)", path)?])?;
        }
        Ok(self.entries.get(path).cloned())
    }

    fn read_entries(&mut self, repo: &Path, specs: Vec<OsString>) -> Result<()> {
        let Some(mut cmd) = self.diff(repo) else {
            return Ok(());
        };
        let records =
            checked_stdout(cmd.arg("--").args(specs).output()).map_err(YamarkError::new)?;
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
            self.entries.insert(path, entry);
        }
        Ok(())
    }
}

fn markdown_siblings(dir: &Path) -> Result<[OsString; 2]> {
    let mut prefix = literal_glob(":(top,glob)", dir)?;
    if !dir.as_os_str().is_empty() {
        prefix.push("/");
    }
    Ok(["*.[mM][dD]", "*.[qQrR][mM][dD]"].map(|extension| {
        let mut spec = prefix.clone();
        spec.push(extension);
        spec
    }))
}

fn spelling_error(path: &Path, kind: &str) -> YamarkError {
    YamarkError::new(format!("Git records this {kind} with a different spelling. Use git mv to record the case-only rename through a temporary name")).with_path(git_path(path))
}

// Git recurses for a literal pathspec naming a directory. Escaping the first
// byte of the basename forces wildmatch to match the complete index pathname.
fn literal_glob(magic: &str, path: &Path) -> Result<OsString> {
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
