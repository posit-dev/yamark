//! Install Git's working-tree conversion while retaining local file metadata.

mod index;
pub(super) use index::{AdoptionStaging, IndexSnapshot};
use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};

use super::{driver, process};

pub(super) enum Checkout {
    Adopt,
    Join,
}

#[derive(Debug, thiserror::Error)]
pub(super) enum InstallError {
    #[error("{0}")]
    Failed(String),
    #[error("{0}")]
    IncompleteRollback(String),
    #[error("{0}. Staged changes were preserved.")]
    IndexBusy(String),
}

impl From<String> for InstallError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

impl From<io::Error> for InstallError {
    fn from(err: io::Error) -> Self {
        Self::Failed(err.to_string())
    }
}

impl Checkout {
    pub(super) fn install(
        self,
        repo_root: &Path,
        paths: &[PathBuf],
        mut snapshot: IndexSnapshot,
    ) -> Result<(), InstallError> {
        // Git rejects an explicitly named skip-worktree entry. It still
        // participates in verification, but has no local file to install.
        let entries = process::git_stdout_bytes(repo_root, ["ls-files", "-t", "-z"])?;
        let omitted: HashSet<_> = entries
            .split(|&byte| byte == 0)
            .filter_map(|entry| entry.strip_prefix(b"S "))
            .collect();
        let paths: Vec<_> = paths
            .iter()
            .filter(|path| !omitted.contains(path.as_os_str().as_encoded_bytes()))
            .collect();

        // Even --force can skip stat-clean files. Check out all targets to a fresh
        // prefix so Git applies its conversions and leaves originals intact if
        // one of the filters fails.
        let converted = process::private_tempdir().map_err(|err| err.to_string())?;
        let mut prefix = OsString::from("--prefix=");
        prefix.push(converted.path());
        prefix.push("/");
        let mut names = Vec::new();
        for path in &paths {
            // Let the scratch filesystem decide which Git names are distinct.
            // The worktree may use different case or normalization rules.
            let scratch = converted.path().join(path);
            fs::create_dir_all(scratch.parent().expect("checkout path has a parent"))?;
            fs::File::create_new(&scratch).map_err(|err| {
                if err.kind() == io::ErrorKind::AlreadyExists {
                    InstallError::Failed(format!(
                        "temporary checkout cannot distinguish {} from another selected path",
                        path.display()
                    ))
                } else {
                    err.into()
                }
            })?;
            names.extend_from_slice(path.as_os_str().as_encoded_bytes());
            names.push(0);
        }
        for path in &paths {
            fs::remove_file(converted.path().join(path))?;
        }
        let mut git = process::git_query(repo_root);
        git.arg("checkout-index")
            .arg(prefix)
            .args(["-z", "--stdin"])
            .stderr(std::process::Stdio::piped());
        process::checked_stdout(driver::run_with_input(&mut git, &names))?;

        // A filter can run while another operation edits and stages a working file.
        // Check the original snapshot and exclude index writers while installing.
        let backups = process::private_tempdir()?;
        let mut install_lock = Some(snapshot.lock("checkout")?);
        let mut changed = Vec::new();
        let result = (|| {
            for path in paths {
                let target = repo_root.join(path);
                let source = converted.path().join(path);
                install_checkout_file(&source, &target, |current| {
                    // A write can fail partway, so record the backup before touching the file.
                    let backup = backups.path().join(path);
                    fs::create_dir_all(backup.parent().expect("backup has a parent"))?;
                    fs::File::create_new(backup)?.write_all(current)?;
                    changed.push(path.as_path());
                    Ok(())
                })
                .map_err(|err| {
                    format!(
                        "{}: failed to install smudged file: {err}",
                        target.display()
                    )
                })?;
            }
            // Private refresh may invoke a user filter. It checks the same snapshot
            // again under the lock before publishing its stat updates.
            drop(install_lock.take());
            snapshot.refresh(repo_root, &changed)?;
            if let Self::Adopt = self {
                super::ensure_no_unstaged_changes(repo_root)?;
            }
            Ok(())
        })();
        if let Err(InstallError::Failed(err)) = &result
            && !changed.is_empty()
        {
            let lock = install_lock
                .map(Ok)
                .unwrap_or_else(|| snapshot.lock("rollback"));
            let mut failures = Vec::new();
            for path in changed {
                let target = repo_root.join(path);
                let restore = match &lock {
                    Ok(_) => {
                        install_checkout_file(&backups.path().join(path), &target, |current| {
                            if current != fs::read(converted.path().join(path))? {
                                return Err(io::Error::other(
                                    "working file changed after installation",
                                ));
                            }
                            Ok(())
                        })
                        .map_err(|err| err.to_string())
                    }
                    Err(err) => Err(err.to_string()),
                };
                if let Err(restore) = restore {
                    failures.push(format!("Failed to restore {}: {restore}", target.display()));
                }
            }
            if !failures.is_empty() {
                let backups = backups.keep();
                return Err(InstallError::IncompleteRollback(format!(
                    "{err}\n{}\nBackups for these paths are in {}",
                    failures.join("\n"),
                    backups.display()
                )));
            }
        }
        result
    }
}

/// Write through an existing regular file handle to preserve its ACL, owner
/// and permissions. A hard-linked file can be kept as-is, but replacing its
/// bytes in place would also edit another path.
fn install_checkout_file(
    source: &Path,
    target: &Path,
    before_write: impl FnOnce(&[u8]) -> io::Result<()>,
) -> io::Result<()> {
    if !fs::symlink_metadata(source)?.is_file() {
        return Err(io::Error::other(
            "expected a regular file in the temporary checkout",
        ));
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let open = |options: &fs::OpenOptions, path: &Path| -> io::Result<fs::File> {
        let file = options.open(path)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::other("expected a regular file"));
        }
        Ok(file)
    };
    let mut converted = Vec::new();
    open(&options, source)?.read_to_end(&mut converted)?;
    let mut current = Vec::new();
    open(&options, target)?.read_to_end(&mut current)?;
    if current == converted {
        return Ok(());
    }
    let mut file = open(options.write(true), target)?;
    // The first read also handles unchanged, read-only files. Back up or
    // compare the bytes of the handle we will actually write.
    current.clear();
    file.read_to_end(&mut current)?;
    if current == converted {
        return Ok(());
    }
    #[cfg(unix)]
    let links = std::os::unix::fs::MetadataExt::nlink(&file.metadata()?);
    #[cfg(windows)]
    let links = winapi_util::file::information(&file)?.number_of_links();
    #[cfg(any(unix, windows))]
    if links > 1 {
        return Err(io::Error::other(
            "cannot rewrite a file with multiple hard links",
        ));
    }
    before_write(&current)?;
    let mut write = |bytes: &[u8]| -> io::Result<()> {
        file.rewind()?;
        file.write_all(bytes)?;
        file.set_len(bytes.len() as u64)
    };
    if let Err(err) = write(&converted) {
        write(&current).map_err(|restore| {
            io::Error::other(format!(
                "{err}; failed to restore original bytes: {restore}"
            ))
        })?;
        return Err(err);
    }
    Ok(())
}
