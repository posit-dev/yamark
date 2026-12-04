//! Install Git's working-tree conversion while retaining local file metadata.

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

impl Checkout {
    pub(super) fn install(self, repo_root: &Path, paths: &[PathBuf]) -> Result<(), String> {
        // Even --force can skip stat-clean files. Check out all targets to a fresh
        // prefix so Git applies its conversions and leaves originals intact if
        // one of the filters fails.
        let converted = process::private_tempdir().map_err(|err| err.to_string())?;
        let mut prefix = OsString::from("--prefix=");
        prefix.push(converted.path());
        prefix.push("/");
        let mut names = Vec::new();
        for path in paths {
            names.extend_from_slice(path.as_os_str().as_encoded_bytes());
            names.push(0);
        }
        let mut git = process::git_query(repo_root);
        git.arg("checkout-index")
            .arg(prefix)
            .args(["--force", "-z", "--stdin"])
            .stderr(std::process::Stdio::piped());
        process::checked_stdout(driver::run_with_input(&mut git, &names))?;

        let mut changed = Vec::new();
        let result = (|| {
            for path in paths {
                let target = repo_root.join(path);
                let source = converted.path().join(path);
                let backup = match self {
                    Self::Adopt => Some(source.as_path()),
                    Self::Join => None,
                };
                if install_checkout_file(&source, &target, backup).map_err(|err| {
                    format!(
                        "{}: failed to install smudged file: {err}",
                        target.display()
                    )
                })? {
                    changed.push(path.as_path());
                }
            }
            refresh_index(repo_root, &changed)?;
            match self {
                Self::Adopt => super::ensure_no_unstaged_changes(repo_root),
                Self::Join => super::ensure_clean_worktree(repo_root),
            }
        })();
        if let Err(err) = &result
            && matches!(self, Self::Adopt)
        {
            for path in changed {
                let target = repo_root.join(path);
                install_checkout_file(&converted.path().join(path), &target, None).map_err(
                    |restore| format!("{err}\nFailed to restore {}: {restore}", target.display()),
                )?;
            }
        }
        result
    }
}

fn refresh_index(repo_root: &Path, changed: &[&Path]) -> Result<(), String> {
    if changed.is_empty() {
        return Ok(());
    }
    // With an old, nonzero cached size, Git may report CRLF files as modified
    // without comparing their clean blobs. Reuse the staged mode and object ID
    // to clear the stat data for changed ordinary entries. Leave skip-worktree
    // and assume-unchanged entries (S/s/h) and unrelated paths alone.
    let names: HashSet<_> = changed
        .iter()
        .map(|path| path.as_os_str().as_encoded_bytes())
        .collect();
    let entries = process::git_stdout_bytes(repo_root, ["ls-files", "-v", "--stage", "-z"])?;
    let mut reset = Vec::new();
    for record in entries.split(|&byte| byte == 0) {
        let Some(entry) = record.strip_prefix(b"H ") else {
            continue;
        };
        let (name, [mode, _, stage]) = process::entry_fields(entry)?;
        if names.contains(name) && stage == b"0" && matches!(mode, b"100644" | b"100755") {
            reset.extend_from_slice(entry);
            reset.push(0);
        }
    }
    if !reset.is_empty() {
        let mut update = process::git_query(repo_root);
        update
            .args(["update-index", "-z", "--index-info"])
            .stderr(std::process::Stdio::piped());
        process::checked_stdout(driver::run_with_input(&mut update, &reset))?;
        process::git_stdout_bytes(repo_root, ["update-index", "--refresh"])?;
    }
    Ok(())
}

/// Write through an existing regular file handle to preserve its ACL, owner
/// and permissions. A hard-linked file can be kept as-is, but replacing its
/// bytes in place would also edit another path.
fn install_checkout_file(source: &Path, target: &Path, backup: Option<&Path>) -> io::Result<bool> {
    let converted = fs::read(source)?;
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
    let open = |options: &fs::OpenOptions| -> io::Result<fs::File> {
        let file = options.open(target)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::other("expected a regular file"));
        }
        Ok(file)
    };
    let mut current = Vec::new();
    open(&options)?.read_to_end(&mut current)?;
    if current == converted {
        return Ok(false);
    }
    let mut file = open(options.write(true))?;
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
    if let Some(backup) = backup {
        fs::write(backup, &current)?;
    }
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
    Ok(true)
}
