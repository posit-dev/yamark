//! Refresh working-tree stat data without restaging files or undoing a
//! concurrent edit to the index.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::SystemTime;

use super::{InstallError, driver, process};

pub(super) fn refresh(repo_root: &Path, changed: &[&Path]) -> Result<(), InstallError> {
    if changed.is_empty() {
        return Ok(());
    }
    // Do both Git updates on a private copy. Only publish the completed
    // stat refresh if the actual index still contains the input we used.
    let path = process::git_stdout_bytes(repo_root, ["rev-parse", "--git-path", "index"])?;
    let index = repo_root.join(
        driver::native_path(path.strip_suffix(b"\n").unwrap_or(&path))
            .map_err(|err| err.to_string())?,
    );
    let scratch = process::private_tempdir().map_err(|err| err.to_string())?;
    let mut input = fs::File::open(&index)?;
    let timestamp = input.metadata()?.modified()?;
    let mut original = Vec::new();
    input.read_to_end(&mut original)?;
    drop(input);
    let private_index = scratch.path().join("index");
    let refreshed = refresh_private(repo_root, changed, &private_index, &original, timestamp);
    // A concurrently staged edit can make --refresh fail against our older
    // copy. Check the live index before allowing adoption to roll back.
    let mut lock = lock_unchanged_index(&index, &original)?;
    if refreshed? {
        io::copy(&mut fs::File::open(&private_index)?, lock.as_file_mut())?;
        lock.as_file()
            .set_permissions(fs::metadata(&index)?.permissions())?;
        lock.as_file()
            .set_modified(fs::metadata(&private_index)?.modified()?)?;
        lock.persist(&index).map_err(|err| err.error)?;
    }
    Ok(())
}

fn refresh_private(
    repo_root: &Path,
    changed: &[&Path],
    private_index: &Path,
    original: &[u8],
    timestamp: SystemTime,
) -> Result<bool, InstallError> {
    let mut copy = fs::File::create(private_index)?;
    copy.write_all(original)?;
    // Git compares entry times to the index timestamp for racily clean files.
    copy.set_modified(timestamp)?;
    drop(copy);

    // Git can register hooks in config as well as in the hooks directory.
    // No repository hook should observe a write to the private index.
    let mut hooks = OsString::from("core.hooksPath=");
    hooks.push(private_index.parent().expect("private index has a parent"));
    let mut overrides = vec![OsString::from("-c"), hooks];
    let keys = process::git_stdout_bytes(repo_root, ["config", "--null", "--name-only", "--list"])?;
    for key in keys.split(|&byte| byte == 0) {
        if key.starts_with(b"hook.")
            && let Some(name) = key.strip_suffix(b".command")
        {
            let mut disable = OsString::from("--config-env=");
            disable.push(driver::native_path(name)?);
            disable.push(".enabled=YAMARK_DISABLE_INDEX_HOOK");
            overrides.push(disable);
        }
    }
    let git = || {
        let mut git = process::git_query(repo_root);
        git.env("GIT_INDEX_FILE", private_index)
            .env("YAMARK_DISABLE_INDEX_HOOK", "false")
            .args(&overrides);
        git
    };
    // With an old, nonzero cached size, Git may report CRLF files as modified
    // without comparing their clean blobs. Reuse the staged mode and object ID
    // to clear the stat data for changed ordinary entries. Leave skip-worktree
    // and assume-unchanged entries (S/s/h) and unrelated paths alone.
    let names: HashSet<_> = changed
        .iter()
        .map(|path| path.as_os_str().as_encoded_bytes())
        .collect();
    let entries =
        process::checked_stdout(git().args(["ls-files", "-v", "--stage", "-z"]).output())?;
    let mut reset = Vec::new();
    for record in entries.split(|&byte| byte == 0) {
        let Some(entry) = record.strip_prefix(b"H ") else {
            continue;
        };
        let (name, [mode, _, stage]) = process::entry_fields(entry).map_err(str::to_owned)?;
        if names.contains(name) && stage == b"0" && matches!(mode, b"100644" | b"100755") {
            reset.extend_from_slice(entry);
            reset.push(0);
        }
    }
    if reset.is_empty() {
        return Ok(false);
    }
    let mut update = git();
    update
        .args(["update-index", "-z", "--index-info"])
        .stderr(std::process::Stdio::piped());
    process::checked_stdout(driver::run_with_input(&mut update, &reset))?;
    process::checked_stdout(git().args(["update-index", "--refresh"]).output())?;
    Ok(true)
}

/// Use Git's lock-file convention: exclusive creation followed by an
/// atomic rename. A failed comparison or write drops the lock untouched.
fn lock_unchanged_index(
    index: &Path,
    original: &[u8],
) -> Result<tempfile::NamedTempFile, InstallError> {
    let mut name = index.file_name().expect("index has a filename").to_owned();
    name.push(".lock");
    let lock = tempfile::Builder::new()
        .prefix(&name)
        .rand_bytes(0)
        .tempfile_in(index.parent().expect("index has a parent directory"))
        .map_err(|err| {
            if err.kind() == io::ErrorKind::AlreadyExists {
                InstallError::IndexBusy("index is locked during refresh")
            } else {
                err.into()
            }
        })?;
    if fs::read(index)? != original {
        return Err(InstallError::IndexBusy("index changed during refresh"));
    }
    Ok(lock)
}
