//! Git subprocess invocation and local configuration access.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;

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

pub(super) fn git_stdout_bytes(
    repo_root: &Path,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
) -> Result<Vec<u8>, String> {
    checked_stdout(git_query(repo_root).args(args).output())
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

/// Git 2.40 introduced `check-attr --source`. Query the command's advertised
/// options so vendor builds with backported support can use the read-only path.
pub(super) fn supports_tree_attributes(repo: &Path) -> Result<bool, String> {
    // Older Git prints short usage on stderr and exits with status 129.
    let help = git_query(repo)
        .args(["check-attr", "-h"])
        .output()
        .map_err(|err| format!("failed to run git: {err}"))?;
    if !help.status.success() && help.status.code() != Some(129) {
        return Err(format_git_error("git check-attr", help));
    }
    Ok([help.stdout, help.stderr]
        .iter()
        .any(|text| String::from_utf8_lossy(text).contains("--source")))
}

/// Older Git reads committed attributes from a private index containing the
/// tree's entries. These releases discover hooks in the hooks directory.
pub(super) struct TreeIndex(tempfile::TempDir);

impl TreeIndex {
    pub(super) fn read_tree(repo: &Path, tree: &str) -> Result<Self, String> {
        let index = Self(
            private_tempdir()
                .map_err(|err| format!("failed to create temporary index directory: {err}"))?,
        );
        // Loading a private index is not a change to the user's index.
        let mut hooks_path = OsString::from("core.hooksPath=");
        hooks_path.push(index.0.path());
        checked_stdout(
            index
                .git(repo)
                .arg("-c")
                .arg(hooks_path)
                .args(["read-tree", tree])
                .output(),
        )?;
        Ok(index)
    }

    pub(super) fn git(&self, repo: &Path) -> ProcessCommand {
        let mut command = git_query(repo);
        command.env("GIT_INDEX_FILE", self.0.path().join("index"));
        command
    }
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
