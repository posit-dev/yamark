//! Git subprocess invocation and local configuration access.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;

// Git exports its caller's pathspec flags to filters. Each internal query
// defines its own path selection, independent of the outer Git command.
pub(super) fn git_query(repo: &Path) -> ProcessCommand {
    let mut command = ProcessCommand::new("git");
    command
        .arg("-C")
        .arg(repo)
        .env_remove("GIT_LITERAL_PATHSPECS")
        .env_remove("GIT_GLOB_PATHSPECS")
        .env_remove("GIT_NOGLOB_PATHSPECS")
        .env_remove("GIT_ICASE_PATHSPECS");
    command
}

/// Snapshot path arguments already have the spelling stored by Git. On macOS,
/// Git would otherwise recompose them as if they came from the filesystem.
pub(super) fn snapshot_query(repo: &Path) -> ProcessCommand {
    let mut command = git_query(repo);
    command.args(["-c", "core.precomposeUnicode=false"]);
    command
}

pub(super) fn run_git_with_paths(
    repo_root: &Path,
    prefix: &[&str],
    paths: &[PathBuf],
) -> Result<(), String> {
    let mut args = prefix
        .iter()
        .map(|arg| OsString::from(*arg))
        .collect::<Vec<_>>();
    args.extend(paths.iter().map(|path| path.as_os_str().to_owned()));
    run_git_os(repo_root, &args)
}

pub(super) fn run_git_os(repo_root: &Path, args: &[OsString]) -> Result<(), String> {
    let output = ProcessCommand::new("git")
        .arg("-C")
        .arg(repo_root)
        .args(args)
        .output()
        .map_err(|err| format!("failed to run git: {err}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format_git_error("git", output))
    }
}

pub(super) fn git_stdout_bytes(
    repo_root: &Path,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
) -> Result<Vec<u8>, String> {
    checked_stdout(git_query(repo_root).args(args).output())
}

pub(super) enum Repository {
    Worktree(PathBuf),
    Bare,
    Outside,
}

impl Repository {
    pub(super) fn root(&self) -> Option<&Path> {
        match self {
            Self::Worktree(root) => Some(root),
            Self::Outside | Self::Bare => None,
        }
    }
}

pub(super) fn discover_repository(dir: &Path) -> Result<Repository, String> {
    let output = git_query(dir)
        .args(["rev-parse", "--show-cdup"])
        .env("LC_ALL", "C")
        .output()
        .map_err(|err| err.to_string())?;
    if !output.status.success() {
        // rev-parse also exits 128 for errors such as an invalid explicit GIT_DIR.
        if output
            .stderr
            .split(|&byte| byte == b'\n')
            .any(|line| line.starts_with(b"fatal: not a git repository (or any "))
            && std::env::var_os("GIT_DIR").is_none()
        {
            return Ok(Repository::Outside);
        }
        return Err(format_git_error("git", output));
    }
    let up = output.stdout;
    // Git emits no record for a bare repo, an empty line at the root,
    // and an absolute path when invoked from outside the worktree.
    up.strip_suffix(b"\n")
        .map(|up| dir.join(super::driver::native_path(up)?).canonicalize())
        .transpose()
        .map(|root| root.map_or(Repository::Bare, Repository::Worktree))
        .map_err(|err| err.to_string())
}

pub(super) fn checked_stdout(
    output: std::io::Result<std::process::Output>,
) -> Result<Vec<u8>, String> {
    let output = output.map_err(|err| format!("failed to run git: {err}"))?;
    if !output.status.success() {
        return Err(format_git_error("git", output));
    }
    Ok(output.stdout)
}

/// Git writes repository contents and object names inside this directory.
pub(super) fn private_tempdir() -> std::io::Result<tempfile::TempDir> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()
    }
    #[cfg(not(unix))]
    tempfile::tempdir()
}

/// Read attributes directly from the commit when Git supports --source (2.40+).
pub(super) fn filter_attributes(
    repo: &Path,
    source: super::BlobSource<'_>,
    names: &[u8],
) -> Result<Vec<u8>, String> {
    let lookup = |git: &mut ProcessCommand| {
        git.args(["-z", "--stdin", "filter"])
            .stderr(std::process::Stdio::piped());
        super::driver::run_with_input(git, names)
    };
    let mut git = git_query(repo);
    git.arg("check-attr");
    let super::BlobSource::Tree(tree) = source else {
        return checked_stdout(lookup(&mut git));
    };
    let output = lookup(git.arg(format!("--source={tree}")));
    if !matches!(&output, Ok(out) if out.status.code() == Some(129)) {
        return checked_stdout(output);
    }

    // Older Git rejects the option with a usage error. Read its attributes
    // from a private index without running repository hooks.
    let scratch = private_tempdir().map_err(|err| err.to_string())?;
    let index = scratch.path().join("index");
    let mut hooks = OsString::from("core.hooksPath=");
    hooks.push(scratch.path());
    checked_stdout(
        git_query(repo)
            .env("GIT_INDEX_FILE", &index)
            .arg("-c")
            .arg(hooks)
            .args(["read-tree", tree])
            .output(),
    )?;
    checked_stdout(lookup(
        git_query(repo)
            .env("GIT_INDEX_FILE", index)
            .args(["check-attr", "--cached"]),
    ))
}

// ls-tree and ls-files --stage emit three ASCII fields, a tab, and the raw path.
pub(super) fn entry_fields(record: &[u8]) -> Result<(&[u8], [&[u8]; 3]), &'static str> {
    let tab = record
        .iter()
        .position(|&byte| byte == b'\t')
        .ok_or("invalid Git entry record")?;
    let mut fields = record[..tab].split(|&byte| byte == b' ');
    let [Some(first), Some(second), Some(third), None] = std::array::from_fn(|_| fields.next())
    else {
        return Err("invalid Git entry metadata");
    };
    Ok((&record[tab + 1..], [first, second, third]))
}

pub(super) fn local_git_config_count(repo_root: &Path, key: &str) -> Result<usize, String> {
    let output = ProcessCommand::new("git")
        .arg("-C")
        .arg(repo_root)
        .arg("config")
        .arg("--local")
        .arg("--get-all")
        .arg(key)
        .output()
        .map_err(|err| format!("failed to run git config: {err}"))?;
    if !output.status.success() {
        if output.status.code() == Some(1) && output.stderr.is_empty() {
            return Ok(0);
        }
        return Err(format_git_error("git config", output));
    }
    String::from_utf8(output.stdout)
        .map_err(|err| format!("git config output was not UTF-8: {err}"))
        .map(|output| output.lines().count())
}

pub(super) fn run_git_config(repo: &Path, key: &str, value: &str) -> Result<(), String> {
    let output = ProcessCommand::new("git")
        .arg("-C")
        .arg(repo)
        .arg("config")
        .arg("--local")
        .arg(key)
        .arg(value)
        .output()
        .map_err(|err| format!("failed to run git config: {err}"))?;
    if output.status.success() {
        return Ok(());
    }
    Err(format_git_error("git config", output))
}

pub(super) fn unset_git_config_key(repo: &Path, key: &str) -> Result<usize, String> {
    let output = ProcessCommand::new("git")
        .arg("-C")
        .arg(repo)
        .arg("config")
        .arg("--local")
        .arg("--get-all")
        .arg(key)
        .output()
        .map_err(|err| format!("failed to run git config: {err}"))?;
    if !output.status.success() {
        if output.status.code() == Some(1) && output.stderr.is_empty() {
            return Ok(0);
        }
        return Err(format_git_error("git config", output));
    }
    let count = String::from_utf8(output.stdout)
        .map_err(|err| format!("git config output was not UTF-8: {err}"))?
        .lines()
        .count();
    let output = ProcessCommand::new("git")
        .arg("-C")
        .arg(repo)
        .arg("config")
        .arg("--local")
        .arg("--unset-all")
        .arg(key)
        .output()
        .map_err(|err| format!("failed to run git config: {err}"))?;
    if output.status.success() {
        return Ok(count);
    }
    Err(format_git_error("git config", output))
}

pub(super) fn git_bool(repo: &Path, key: &str, default: &str) -> Result<bool, String> {
    git_stdout(
        repo,
        ["config", "--type=bool", "--default", default, "--get", key],
    )
    .map(|value| value.trim_end() == "true")
}

pub(super) fn git_stdout(
    repo: &Path,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
) -> Result<String, String> {
    String::from_utf8(git_stdout_bytes(repo, args)?)
        .map_err(|err| format!("git output was not UTF-8: {err}"))
}

fn format_git_error(command: &str, output: std::process::Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stderr = stderr.trim();
    if stderr.is_empty() {
        format!("{command} failed with status {}", output.status)
    } else {
        format!("{command} failed: {stderr}")
    }
}
