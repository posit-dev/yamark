//! Refresh working-tree stat data without restaging files or undoing a
//! concurrent edit to the index.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use super::{InstallError, driver, process};

pub(in crate::cli::git_filter) struct IndexSnapshot {
    path: PathBuf,
    contents: Vec<u8>,
    timestamp: SystemTime,
}

impl IndexSnapshot {
    pub(in crate::cli::git_filter) fn read(repo: &Path) -> Result<Option<Self>, InstallError> {
        let name = process::git_stdout_bytes(repo, ["rev-parse", "--git-path", "index"])?;
        let path = repo.join(driver::native_path(
            name.strip_suffix(b"\n").unwrap_or(&name),
        )?);
        let mut file = match fs::File::open(&path) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        let timestamp = file.metadata()?.modified()?;
        let mut contents = Vec::new();
        file.read_to_end(&mut contents)?;
        Ok(Some(Self {
            path,
            contents,
            timestamp,
        }))
    }

    pub(super) fn lock(&self, operation: &'static str) -> Result<IndexLock, InstallError> {
        lock_unchanged_index(&self.path.canonicalize()?, &self.contents, operation)
    }

    pub(super) fn refresh(&mut self, repo: &Path, changed: &[&Path]) -> Result<(), InstallError> {
        if changed.is_empty() {
            return Ok(());
        }
        self.edit(repo, "refresh", |git| refresh_files(changed, git))
    }

    /// Keep the exact published index for any subsequent step of the operation.
    fn edit(
        &mut self,
        repo: &Path,
        operation: &'static str,
        edit: impl FnOnce(&dyn Fn() -> Command) -> Result<bool, InstallError>,
    ) -> Result<(), InstallError> {
        let scratch = process::private_tempdir()?;
        let private_index = scratch.path().join("index");
        let edited = edit_private(repo, &private_index, &self.contents, self.timestamp, edit);
        // Git locks and renames the target of a symlinked index. Check it even
        // when a concurrent edit caused the private refresh to fail.
        let index = self.path.canonicalize()?;
        let mut lock = lock_unchanged_index(&index, &self.contents, operation)?;
        if edited? {
            let mut file = fs::File::open(&private_index)?;
            let timestamp = file.metadata()?.modified()?;
            let mut contents = Vec::new();
            file.read_to_end(&mut contents)?;
            lock.file.write_all(&contents)?;
            lock.file
                .as_file()
                .set_permissions(fs::metadata(&index)?.permissions())?;
            lock.file.as_file().set_modified(timestamp)?;
            // Git flushed the private index. Flush the copy before publishing it.
            lock.file.as_file().sync_all()?;
            lock.file.persist(&index).map_err(|err| err.error)?;
            self.contents = contents;
            self.timestamp = timestamp;
        }
        Ok(())
    }
}

fn edit_private(
    repo_root: &Path,
    private_index: &Path,
    original: &[u8],
    timestamp: SystemTime,
    edit: impl FnOnce(&dyn Fn() -> Command) -> Result<bool, InstallError>,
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
            .args(&overrides)
            .arg("--literal-pathspecs");
        git
    };
    edit(&git)
}

fn refresh_files(changed: &[&Path], git: &dyn Fn() -> Command) -> Result<bool, InstallError> {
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
    let mut refresh = git()
        .args(["update-index", "--ignore-submodules", "--refresh"])
        .output()?;
    // Git reports dirty paths on stdout and other refresh errors on stderr.
    if !refresh.stderr.ends_with(b"\n") {
        refresh.stderr.push(b'\n');
    }
    refresh.stderr.append(&mut refresh.stdout);
    process::checked_stdout(Ok(refresh))?;
    Ok(true)
}

pub(super) struct IndexLock {
    // Fields drop in declaration order. Unlink the lock before delivering a
    // pending signal, including on a failed index comparison or publication.
    file: tempfile::NamedTempFile,
    #[cfg(unix)]
    _signals: DeferredSignals,
}

#[cfg(unix)]
struct DeferredSignals(nix::sys::signal::SigSet);

#[cfg(unix)]
impl DeferredSignals {
    fn block() -> io::Result<Self> {
        use nix::sys::signal::{SigSet, SigmaskHow, Signal::*};
        let mut signals = SigSet::empty();
        for signal in [SIGHUP, SIGINT, SIGQUIT, SIGTERM] {
            signals.add(signal);
        }
        Ok(Self(signals.thread_swap_mask(SigmaskHow::SIG_BLOCK)?))
    }
}

#[cfg(unix)]
impl Drop for DeferredSignals {
    fn drop(&mut self) {
        self.0.thread_set_mask().expect("restore saved signal mask");
    }
}

/// Use Git's lock-file convention: exclusive creation followed by an
/// atomic rename. A failed comparison or write drops the lock untouched.
fn lock_unchanged_index(
    index: &Path,
    original: &[u8],
    operation: &'static str,
) -> Result<IndexLock, InstallError> {
    let mut name = index.file_name().expect("index has a filename").to_owned();
    name.push(".lock");
    // Only the CLI thread is live in this section. Git subprocesses and their
    // pipe writers run before acquiring the lock or after releasing it.
    #[cfg(unix)]
    let signals = DeferredSignals::block()?;
    let file = tempfile::Builder::new()
        .prefix(&name)
        .rand_bytes(0)
        .tempfile_in(index.parent().expect("index has a parent directory"))
        .map_err(|err| {
            if err.kind() == io::ErrorKind::AlreadyExists {
                InstallError::IndexBusy(format!("index is locked during {operation}"))
            } else {
                err.into()
            }
        })?;
    let lock = IndexLock {
        file,
        #[cfg(unix)]
        _signals: signals,
    };
    if fs::read(index)? != original {
        return Err(InstallError::IndexBusy(format!(
            "index changed during {operation}"
        )));
    }
    Ok(lock)
}

pub(in crate::cli::git_filter) struct AdoptionStaging {
    initial: Option<IndexSnapshot>,
    entries: HashSet<Vec<u8>>,
}

impl AdoptionStaging {
    pub(in crate::cli::git_filter) fn begin(repo: &Path) -> Result<Self, String> {
        Ok(Self {
            initial: IndexSnapshot::read(repo).map_err(|err| err.to_string())?,
            entries: HashSet::new(),
        })
    }

    pub(in crate::cli::git_filter) fn stage(
        &mut self,
        repo: &Path,
        targets: &[PathBuf],
    ) -> Result<IndexSnapshot, String> {
        let mut records = Vec::new();
        let mut staged = self.initial.take().ok_or("index changed during staging")?;
        staged
            .edit(repo, "staging", |git| {
                // Publish attributes and normalized targets together. Taking a new
                // snapshot between these adds could adopt another writer's staged blob.
                process::checked_stdout(git().args(["add", "--", ".gitattributes"]).output())?;
                process::checked_stdout(
                    git()
                        .args(["add", "--renormalize", "--"])
                        .args(targets)
                        .output(),
                )?;
                records = process::checked_stdout(
                    git()
                        .args(["ls-files", "-v", "--stage", "-z", "--", ".gitattributes"])
                        .args(targets)
                        .output(),
                )?;
                Ok(true)
            })
            .map_err(|err| err.to_string())?;
        // Only a successful publication gives adoption ownership of these entries.
        self.entries.extend(
            records
                .split(|&b| b == 0)
                .filter(|entry| !entry.is_empty())
                .map(<[u8]>::to_vec),
        );
        Ok(staged)
    }

    pub(in crate::cli::git_filter) fn rollback(&self, repo: &Path) -> Result<(), InstallError> {
        if self.entries.is_empty() {
            return Ok(());
        }
        let mut snapshot = IndexSnapshot::read(repo)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Git index is missing"))?;
        snapshot.edit(repo, "rollback", |git| {
            let records =
                process::checked_stdout(git().args(["ls-files", "-v", "--stage", "-z"]).output())?;
            let mut paths = Vec::new();
            for entry in records
                .split(|&b| b == 0)
                .filter(|entry| self.entries.contains(*entry))
            {
                // Compare the whole record, including mode, object ID and index flags.
                let (name, _) = process::entry_fields(&entry[2..]).map_err(str::to_owned)?;
                paths.push(driver::native_path(name)?);
            }
            if paths.is_empty() {
                return Ok(false);
            }
            process::checked_stdout(
                git()
                    .args(["reset", "-q", "HEAD", "--"])
                    .args(paths)
                    .output(),
            )?;
            Ok(true)
        })
    }
}
