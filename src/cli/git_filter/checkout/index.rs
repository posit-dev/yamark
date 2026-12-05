//! Read the staged entries from the Git index image that supplied its checksum.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use super::super::driver::native_path;
use super::super::process::{checked_stdout, git_query, git_stdout, private_tempdir};
use super::Entry;
use crate::diagnostic::{Result, YamarkError};

pub(super) struct IndexSnapshot {
    pub(super) version: IndexVersion,
    pub(super) entries: BTreeMap<PathBuf, Entry>,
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
    pub(super) fn load(repo: &Path, version: IndexVersion, file: Option<File>) -> Result<Self> {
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
