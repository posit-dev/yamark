use std::ffi::OsStr;
use std::path::Path;

use assert_cmd::Command;

pub fn in_fixture(mut command: Command, cwd: &Path) -> Command {
    command.current_dir(cwd);
    // Hooks and Git plumbing can export paths into the caller's repository.
    // Discover the fixture from its cwd and leave the caller's -c options behind.
    for key in include_str!("git-local-env.txt").lines() {
        command.env_remove(key);
    }
    // Only drivers installed by the fixture may convert its files.
    command.env("GIT_CONFIG_GLOBAL", "/dev/null");
    command.env("GIT_CONFIG_NOSYSTEM", "1");
    command
}

pub fn git(repo: &Path, args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Vec<u8> {
    in_fixture(Command::new("git"), repo)
        .args(args)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone()
}
