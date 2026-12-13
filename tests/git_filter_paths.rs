use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::Path;

use assert_cmd::Command;
use tempfile::tempdir;

#[path = "support/git.rs"]
mod git_fixture;
use git_fixture::{git, in_fixture as in_repo};

const CANONICAL: &[u8] = b"First sentence.\nSecond sentence?\n";
const WRAPPED: &[u8] = b"First sentence. Second sentence?\n";

#[test]
fn git_filter_preserves_quoted_names() {
    check_git_filter_paths(&[OsString::from("café.md"), OsString::from("with space.md")]);
}

// Windows filenames cannot contain line feeds, tabs, quotes, or backslashes.
#[cfg(unix)]
#[test]
fn git_filter_preserves_names_with_record_delimiters() {
    check_git_filter_paths(&[
        OsString::from("line\nbreak.md"),
        OsString::from("tab\tname.md"),
        OsString::from("quote\"name.md"),
        OsString::from("back\\slash.md"),
        OsString::from("--leading-dash.md"),
    ]);
}

// APFS rejects these names; Linux can materialize the complete checkout.
#[cfg(target_os = "linux")]
#[test]
fn git_filter_preserves_native_paths() {
    use std::os::unix::ffi::OsStringExt;
    check_git_filter_paths(&[
        OsString::from("regular.md"),
        OsString::from_vec(b"post-\xff.md".to_vec()),
    ]);
}

fn check_git_filter_paths(paths: &[OsString]) {
    for quote_paths in ["true", "false"] {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_repo(root);
        git(root, ["config", "core.quotePath", quote_paths]);
        fs::write(root.join(".gitattributes"), "*.md filter=yamark-md\n").unwrap();
        fs::write(root.join("unrelated.bin"), b"\0\xff\n\x80\r").unwrap();
        for path in paths {
            fs::write(root.join(path), WRAPPED).unwrap();
        }
        git(root, ["add", "."]);
        git(root, ["commit", "-q", "-m", "fixture"]);

        yamark(root)
            .args(["git-filter", "setup", "--markdown-wrap-at-column", "32"])
            .assert()
            .success()
            .stderr("");
        // Installing the driver does not touch user files or stage anything.
        for path in paths {
            assert_eq!(index_blob(root, path), WRAPPED);
            assert_eq!(fs::read(root.join(path)).unwrap(), WRAPPED);
        }
        git(root, ["add", "--renormalize", "."]);
        git(root, ["commit", "-q", "-m", "normalize"]);
        check(root, paths.len());
        for path in paths {
            assert_eq!(index_blob(root, path), CANONICAL);
            assert_eq!(fs::read(root.join(path)).unwrap(), WRAPPED);
            // Only the fixture's files are removed, forcing a fresh Git checkout.
            fs::remove_file(root.join(path)).unwrap();
        }
        git(root, ["checkout-index", "--force", "--all"]);
        for path in paths {
            assert_eq!(fs::read(root.join(path)).unwrap(), WRAPPED);
        }
        assert_eq!(
            fs::read(root.join("unrelated.bin")).unwrap(),
            b"\0\xff\n\x80\r"
        );
        assert_eq!(git(root, ["status", "--porcelain"]), b"");
    }
}

#[test]
fn git_attributes_exclude_non_utf8_content_from_clean_and_smudge() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_repo(root);
    let utf16 = [0xff, 0xfe, b'#', 0, b'\n', 0];
    fs::write(root.join("NEWS.md"), utf16).unwrap();
    fs::write(root.join("post.md"), WRAPPED).unwrap();
    fs::write(
        root.join(".gitattributes"),
        "*.md filter=yamark-md\nNEWS.md -filter\n",
    )
    .unwrap();
    git(root, ["add", "."]);
    git(root, ["commit", "-q", "-m", "fixture"]);
    // Select only post.md locally, so the shared NEWS.md exception is effective.
    yamark(root)
        .args(["git-filter", "setup", "post.md"])
        .assert()
        .success();
    git(root, ["add", "--renormalize", "."]);
    git(root, ["commit", "-q", "-m", "normalize"]);
    assert_eq!(index_blob(root, OsStr::new("NEWS.md")), utf16);
    check(root, 1);
    fs::remove_file(root.join("NEWS.md")).unwrap();
    git(root, ["checkout-index", "--force", "--", "NEWS.md"]);
    assert_eq!(fs::read(root.join("NEWS.md")).unwrap(), utf16);

    let revised = [0xff, 0xfe, b'#', 0, b'#', 0, b'\n', 0];
    fs::write(root.join("NEWS.md"), revised).unwrap();
    git(root, ["add", "NEWS.md"]);
    assert_eq!(index_blob(root, OsStr::new("NEWS.md")), revised);
}

#[test]
fn checkout_does_not_depend_on_the_outgoing_config() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_repo(root);
    fs::write(root.join(".gitattributes"), "*.md filter=yamark-md\n").unwrap();
    fs::write(root.join("NEWS.md"), CANONICAL).unwrap();
    fs::write(root.join("yamark.toml"), "[format]\n").unwrap();
    git(root, ["add", "."]);
    git(root, ["commit", "-q", "-m", "first"]);
    let first = String::from_utf8(git(root, ["rev-parse", "HEAD"])).unwrap();
    fs::write(
        root.join("NEWS.md"),
        "New first sentence.\nSecond sentence?\n",
    )
    .unwrap();
    fs::write(
        root.join("yamark.toml"),
        "[format]\nexclude = [\"NEWS.md\"]\n",
    )
    .unwrap();
    git(root, ["add", "."]);
    git(root, ["commit", "-q", "-m", "second"]);
    yamark(root)
        .args(["git-filter", "setup", "NEWS.md"])
        .assert()
        .success();

    // Git checks out NEWS.md before yamark.toml; outgoing exclusions must not
    // prevent the incoming blob from being smudged.
    git(root, ["checkout", "-q", "--detach", first.trim()]);
    assert_eq!(fs::read(root.join("NEWS.md")).unwrap(), WRAPPED);
    assert_eq!(git(root, ["status", "--porcelain"]), b"");
}

#[test]
fn committed_check_skips_symlinks_and_submodules_and_leaves_index_unchanged() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_repo(root);
    fs::write(root.join(".gitattributes"), "*.md filter=yamark-md\n").unwrap();
    fs::write(root.join("post.md"), CANONICAL).unwrap();
    git(root, ["add", "."]);
    git(root, ["commit", "-q", "-m", "fixture"]);
    let commit = String::from_utf8(git(root, ["rev-parse", "HEAD"])).unwrap();
    let blob = in_repo(Command::new("git"), root)
        .args(["hash-object", "-w", "--stdin"])
        .write_stdin("missing-target")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let blob = String::from_utf8(blob).unwrap();
    // Write Git entries directly: this test does not require symlink privileges.
    git(
        root,
        [
            "update-index",
            "--add",
            "--cacheinfo",
            "120000",
            blob.trim(),
            "link.md",
        ],
    );
    git(
        root,
        [
            "update-index",
            "--add",
            "--cacheinfo",
            "160000",
            commit.trim(),
            "submodule.md",
        ],
    );
    git(root, ["commit", "-q", "-m", "non-regular entries"]);
    fs::write(root.join("yamark.toml"), "invalid TOML").unwrap();
    fs::write(root.join("post.md"), "Unstaged edit.\n").unwrap();
    let index_before = fs::read(root.join(".git/index")).unwrap();
    check(root, 1);
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index_before);
    assert_eq!(fs::read(root.join("post.md")).unwrap(), b"Unstaged edit.\n");
    assert_eq!(fs::read(root.join("yamark.toml")).unwrap(), b"invalid TOML");
}

#[test]
fn removed_installation_commands_fail_before_mutating_the_repository() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_repo(root);
    fs::write(root.join("post.md"), WRAPPED).unwrap();
    git(root, ["add", "."]);
    git(root, ["commit", "-q", "-m", "fixture"]);
    let index = fs::read(root.join(".git/index")).unwrap();
    let config = fs::read(root.join(".git/config")).unwrap();
    for command in ["adopt", "join"] {
        yamark(root).args(["git-filter", command]).assert().code(2);
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
        assert_eq!(fs::read(root.join(".git/config")).unwrap(), config);
        assert_eq!(fs::read(root.join("post.md")).unwrap(), WRAPPED);
        assert!(!root.join(".gitattributes").exists());
        assert!(!root.join(".git/info/attributes").exists());
    }
}

#[test]
fn setup_and_teardown_preserve_the_repository_merge_policy() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_repo(root);
    git(root, ["config", "merge.renormalize", "false"]);
    yamark(root)
        .args(["git-filter", "setup"])
        .assert()
        .success();
    assert_eq!(git(root, ["config", "merge.renormalize"]), b"false\n");
    yamark(root)
        .args(["git-filter", "teardown"])
        .assert()
        .success();
    assert_eq!(git(root, ["config", "merge.renormalize"]), b"false\n");
}

fn check(root: &Path, count: usize) {
    yamark(root)
        .args(["git-filter", "check", "--markdown-wrap-at-column", "32"])
        .assert()
        .success()
        .stdout(format!(
            "yamark Git filter check passed for {count} Markdown file(s).\n"
        ))
        .stderr("");
}

fn init_repo(root: &Path) {
    git(root, ["init", "-q"]);
    git(root, ["config", "user.name", "Git Filter Test"]);
    git(root, ["config", "user.email", "git-filter@example.test"]);
    git(root, ["config", "commit.gpgSign", "false"]);
    git(root, ["config", "core.autocrlf", "false"]);
}

fn index_blob(root: &Path, path: &OsStr) -> Vec<u8> {
    let mut spec = OsString::from(":");
    spec.push(path);
    git(root, [OsStr::new("show"), &spec])
}

fn yamark(root: &Path) -> Command {
    in_repo(Command::cargo_bin("yamark").unwrap(), root)
}
