use std::path::Path;

use assert_cmd::Command;

pub fn git(repo: &Path, args: &[&str]) -> Vec<u8> {
    Command::new("git")
        .current_dir(repo)
        .args(args)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone()
}

pub fn init(repo: &Path) {
    git(repo, &["init", "-q"]);
    for (key, value) in [
        ("user.name", "Git Filter Test"),
        ("user.email", "git-filter@example.test"),
        ("commit.gpgSign", "false"),
        ("core.autocrlf", "false"),
        ("core.hooksPath", ".git/no-hooks"),
    ] {
        git(repo, &["config", key, value]);
    }
}

pub fn setup_filter(repo: &Path) {
    Command::cargo_bin("yamark")
        .unwrap()
        .current_dir(repo)
        .args(["git-filter", "setup"])
        .assert()
        .success();
}
