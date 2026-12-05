use std::fs;

use assert_cmd::Command;
use tempfile::tempdir;

#[test]
fn git_filter_adopts_quoted_names() {
    check_git_filter_paths(&["café.md", "with space.md", "-it's $5!.md"]);
}

// Windows filenames cannot contain line feeds, tabs, quotes, or backslashes.
#[cfg(unix)]
#[test]
fn git_filter_adopts_names_with_record_delimiters() {
    check_git_filter_paths(&[
        "line\nbreak.md",
        "tab\tname.md",
        "quote\"name.md",
        "back\\slash.md",
    ]);
}

// APFS rejects these names; Linux can materialize the complete checkout.
#[cfg(target_os = "linux")]
#[test]
fn git_filter_preserves_native_paths_through_adopt_check_and_join() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    for quote_paths in ["true", "false"] {
        let dir = tempdir().unwrap();
        let markdown_paths = [
            OsString::from("regular.md"),
            OsString::from_vec(b"post-\xff.md".to_vec()),
        ];
        let binary_path = OsString::from_vec(b"unrelated-\xfe.bin".to_vec());
        let binary_contents = b"\0\xff\n\x80\r";
        let canonical = b"First sentence.\nSecond sentence?\n";
        let wrapped = b"First sentence. Second sentence?\n";
        let git = |args: &[&str]| {
            Command::new("git")
                .current_dir(dir.path())
                .args(args)
                .assert()
                .success()
                .get_output()
                .stdout
                .clone()
        };
        let index_blob = |path: &OsString| {
            let mut spec = OsString::from(":");
            spec.push(path);
            Command::new("git")
                .current_dir(dir.path())
                .arg("show")
                .arg(spec)
                .assert()
                .success()
                .get_output()
                .stdout
                .clone()
        };
        let assert_files = |phase: &str, worktree: &[u8]| {
            for path in &markdown_paths {
                assert_eq!(
                    index_blob(path),
                    canonical,
                    "{phase}: index, core.quotePath={quote_paths}, path={path:?}"
                );
                assert_eq!(
                    fs::read(dir.path().join(path)).unwrap(),
                    worktree,
                    "{phase}: worktree, core.quotePath={quote_paths}, path={path:?}"
                );
            }
            assert_eq!(index_blob(&binary_path), binary_contents);
            assert_eq!(
                fs::read(dir.path().join(&binary_path)).unwrap(),
                binary_contents
            );
        };
        let check = || {
            Command::cargo_bin("yamark")
                .unwrap()
                .current_dir(dir.path())
                .args(["git-filter", "check", "--markdown-wrap-at-column", "32"])
                .assert()
                .success()
                .stdout("yamark Git filter check passed for 2 Markdown file(s).\n")
                .stderr("");
        };

        git(&["init", "-q"]);
        git(&["config", "user.name", "Git Filter Test"]);
        git(&["config", "user.email", "git-filter@example.test"]);
        git(&["config", "commit.gpgSign", "false"]);
        git(&["config", "core.autocrlf", "false"]);
        git(&["config", "core.quotePath", quote_paths]);
        for path in &markdown_paths {
            fs::write(dir.path().join(path), wrapped).unwrap();
        }
        fs::write(dir.path().join(&binary_path), binary_contents).unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "fixture"]);

        Command::cargo_bin("yamark")
            .unwrap()
            .current_dir(dir.path())
            .args(["git-filter", "adopt", "--markdown-wrap-at-column", "32"])
            .assert()
            .success()
            .stderr("");
        assert_files("after adopt", wrapped);
        git(&["commit", "-q", "-m", "adopt"]);
        check();

        Command::cargo_bin("yamark")
            .unwrap()
            .current_dir(dir.path())
            .args(["git-filter", "teardown"])
            .assert()
            .success()
            .stderr("");
        // Changing the filter does not invalidate Git's stat cache. Even a
        // forced checkout can skip an existing stat-clean file; remove only
        // these owned fixture files to require a fresh, unfiltered checkout.
        for path in &markdown_paths {
            fs::remove_file(dir.path().join(path)).unwrap();
        }
        git(&["checkout-index", "--force", "--all"]);
        assert_files("after teardown and fresh checkout", canonical);
        assert_eq!(git(&["status", "--porcelain"]), b"");

        Command::cargo_bin("yamark")
            .unwrap()
            .current_dir(dir.path())
            .args(["git-filter", "join", "--markdown-wrap-at-column", "32"])
            .assert()
            .success()
            .stderr("");
        assert_files("after join", wrapped);
        check();
        assert_eq!(git(&["status", "--porcelain"]), b"");
    }
}

#[test]
fn git_filter_adopts_a_repository_with_an_excluded_non_utf8_file() {
    let dir = tempdir().unwrap();
    let git = |args: &[&str]| {
        Command::new("git")
            .current_dir(dir.path())
            .args(args)
            .assert()
            .success()
            .get_output()
            .stdout
            .clone()
    };
    let utf16 = [0xff, 0xfe, b'#', 0x00, b'\n', 0x00];
    git(&["init", "-q"]);
    git(&["config", "user.name", "Git Filter Test"]);
    git(&["config", "user.email", "git-filter@example.test"]);
    git(&["config", "commit.gpgSign", "false"]);
    git(&["config", "core.autocrlf", "false"]);
    fs::write(
        dir.path().join("yamark.toml"),
        "[format]\nexclude = [\"NEWS.md\"]\n",
    )
    .unwrap();
    fs::write(dir.path().join("NEWS.md"), utf16).unwrap();
    fs::write(
        dir.path().join("post.md"),
        "First sentence. Second sentence?\n",
    )
    .unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "fixture"]);

    Command::cargo_bin("yamark")
        .unwrap()
        .current_dir(dir.path())
        .args(["git-filter", "adopt", "--markdown-wrap-at-column", "32"])
        .assert()
        .success()
        .stderr("");
    assert_eq!(git(&["show", ":NEWS.md"]), utf16);
    assert_eq!(fs::read(dir.path().join("NEWS.md")).unwrap(), utf16);
    assert_eq!(
        git(&["show", ":post.md"]),
        b"First sentence.\nSecond sentence?\n"
    );
    git(&["commit", "-q", "-m", "adopt"]);

    let copy = tempdir().unwrap();
    git(&[
        "worktree",
        "add",
        "-q",
        "--detach",
        copy.path().to_str().unwrap(),
        "HEAD",
    ]);
    assert_eq!(fs::read(copy.path().join("NEWS.md")).unwrap(), utf16);
    assert_eq!(
        fs::read(copy.path().join("post.md")).unwrap(),
        b"First sentence. Second sentence?\n"
    );
    assert!(git(&["-C", copy.path().to_str().unwrap(), "status", "--porcelain"]).is_empty());

    // checkout-index supplies a blob without a source tree. Select its staged
    // config even while both files are absent from the working directory.
    fs::remove_file(copy.path().join("NEWS.md")).unwrap();
    fs::remove_file(copy.path().join("post.md")).unwrap();
    fs::remove_file(copy.path().join("yamark.toml")).unwrap();
    Command::cargo_bin("yamark")
        .unwrap()
        .current_dir(dir.path())
        .args(["git-filter", "check", "--repo"])
        .arg(copy.path())
        .assert()
        .success()
        .stderr("");
    git(&[
        "-C",
        copy.path().to_str().unwrap(),
        "checkout-index",
        "--",
        "NEWS.md",
        "post.md",
        "yamark.toml",
    ]);
    assert_eq!(fs::read(copy.path().join("NEWS.md")).unwrap(), utf16);
    assert_eq!(
        fs::read(copy.path().join("post.md")).unwrap(),
        b"First sentence. Second sentence?\n"
    );

    Command::cargo_bin("yamark")
        .unwrap()
        .current_dir(dir.path())
        .args(["git-filter", "check", "--markdown-wrap-at-column", "32"])
        .assert()
        .success()
        .stdout("yamark Git filter check passed for 2 Markdown file(s).\n")
        .stderr("");

    // Staging a new revision runs the clean filter on the excluded file.
    let revised = [0xff, 0xfe, b'#', 0x00, b'#', 0x00, b'\n', 0x00];
    fs::write(dir.path().join("NEWS.md"), revised).unwrap();
    git(&["add", "NEWS.md"]);
    assert_eq!(git(&["show", ":NEWS.md"]), revised);

    // Switch both ways across a change to a nested config.
    fs::create_dir(dir.path().join("docs")).unwrap();
    let ordinary = b"First sentence. Second sentence?\n";
    fs::write(dir.path().join("docs/notes.md"), ordinary).unwrap();
    git(&["add", "docs"]);
    git(&["commit", "-q", "-m", "selected notes"]);
    let select = String::from_utf8(git(&["rev-parse", "HEAD"])).unwrap();
    let copy_path = copy.path().to_str().unwrap();
    git(&["-C", copy_path, "checkout", "-q", "--detach", select.trim()]);
    assert_eq!(
        fs::read(copy.path().join("docs/notes.md")).unwrap(),
        ordinary
    );
    fs::write(
        dir.path().join("docs/yamark.toml"),
        "[format]\nexclude = [\"notes.md\"]\n",
    )
    .unwrap();
    let excluded = b"#   New\n\nFirst sentence. Second sentence.\n";
    fs::write(dir.path().join("docs/notes.md"), excluded).unwrap();
    git(&["add", "docs"]);
    git(&["commit", "-q", "-m", "excluded notes"]);
    let skip = String::from_utf8(git(&["rev-parse", "HEAD"])).unwrap();
    git(&["-C", copy_path, "checkout", "-q", "--detach", skip.trim()]);
    assert_eq!(
        fs::read(copy.path().join("docs/notes.md")).unwrap(),
        excluded
    );
    assert!(git(&["-C", copy_path, "status", "--porcelain"]).is_empty());
    git(&["-C", copy_path, "checkout", "-q", "--detach", select.trim()]);
    assert_eq!(
        fs::read(copy.path().join("docs/notes.md")).unwrap(),
        ordinary
    );
    assert!(git(&["-C", copy_path, "status", "--porcelain"]).is_empty());

    let unstaged = b"#   This spelling is intentional\n";
    fs::write(copy.path().join("docs/notes.md"), unstaged).unwrap();
    git(&[
        "-C",
        copy_path,
        "-c",
        "filter.yamark-md.clean=cat",
        "add",
        "docs/notes.md",
    ]);
    assert_eq!(git(&["-C", copy_path, "show", ":docs/notes.md"]), unstaged);
}

#[test]
fn restores_under_pathspec_flags_use_literal_filter_config_paths() {
    let dir = tempdir().unwrap();
    let git = |args: &[&str]| {
        Command::new("git")
            .current_dir(dir.path())
            .args(args)
            .assert()
            .success();
    };
    git(&["init", "-q"]);
    git(&["config", "user.name", "Git Filter Test"]);
    git(&["config", "user.email", "git-filter@example.test"]);
    git(&["config", "commit.gpgSign", "false"]);
    git(&["config", "core.autocrlf", "false"]);
    fs::create_dir(dir.path().join("[docs]")).unwrap();
    fs::write(
        dir.path().join("[docs]/yamark.toml"),
        "[format]\nexclude = ['*.md']\n",
    )
    .unwrap();
    let path = dir.path().join("[docs]/doc.md");
    let original = b"#    Keep this spacing\n";
    fs::write(&path, original).unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "fixture"]);
    Command::cargo_bin("yamark")
        .unwrap()
        .current_dir(dir.path())
        .args(["git-filter", "setup"])
        .assert()
        .success();
    for flag in [
        "--icase-pathspecs",
        "--glob-pathspecs",
        "--noglob-pathspecs",
        "--literal-pathspecs",
    ] {
        fs::remove_file(&path).unwrap();
        // "." is a directory selector under every pathspec mode.
        git(&[flag, "restore", "--source=HEAD", "--worktree", "--", "."]);
        assert_eq!(fs::read(&path).unwrap(), original, "{flag}");
    }
}

#[test]
fn non_fast_forward_merge_wraps_prose_and_preserves_newly_excluded_bytes() {
    check_incoming_files(&["merge", "--no-ff", "--no-edit", "incoming"]);
}

#[test]
fn cherry_pick_wraps_prose_and_preserves_newly_excluded_bytes() {
    check_incoming_files(&["cherry-pick", "incoming"]);
}

fn check_incoming_files(integrate: &[&str]) {
    let dir = tempdir().unwrap();
    let repo = dir.path();
    let git = |args: &[&str]| {
        Command::new("git")
            .current_dir(repo)
            .args(args)
            .assert()
            .success()
            .get_output()
            .stdout
            .clone()
    };
    git(&["init", "-q"]);
    git(&["config", "user.name", "Git Filter Test"]);
    git(&["config", "user.email", "git-filter@example.test"]);
    git(&["config", "commit.gpgSign", "false"]);
    git(&["config", "core.autocrlf", "false"]);
    git(&["config", "core.hooksPath", ".git/no-hooks"]);
    git(&["config", "merge.renormalize", "false"]);
    fs::create_dir(repo.join("docs")).unwrap();
    fs::write(repo.join("docs/doc.md"), "# Base\n").unwrap();
    fs::write(repo.join("notes.md"), "Old paragraph.\n").unwrap();
    git(&["add", "-f", "--", "docs/doc.md", "notes.md"]);
    git(&["commit", "-qm", "base"]);
    Command::cargo_bin("yamark")
        .unwrap()
        .current_dir(repo)
        .args(["git-filter", "setup"])
        .assert()
        .success();
    git(&["branch", "local"]);
    git(&["checkout", "-qb", "incoming"]);
    let incoming = b"#   Leave this heading alone\n";
    fs::write(
        repo.join("docs/yamark.toml"),
        "[format]\nexclude = ['doc.md']\n",
    )
    .unwrap();
    fs::write(repo.join("docs/doc.md"), incoming).unwrap();
    let prose = b"First sentence. Another sentence.\n";
    let stored_prose = b"First sentence.\nAnother sentence.\n";
    fs::write(repo.join("notes.md"), prose).unwrap();
    fs::write(repo.join("docs/also.md"), prose).unwrap();
    git(&["add", "-f", "--", "docs", "notes.md"]);
    git(&["commit", "-qm", "exclude doc"]);
    assert_eq!(git(&["show", "HEAD:docs/doc.md"]), incoming);
    git(&["checkout", "-q", "local"]);
    fs::write(repo.join("other.txt"), "unrelated\n").unwrap();
    git(&["add", "-f", "--", "other.txt"]);
    git(&["commit", "-qm", "diverge"]);

    git(integrate);
    assert_eq!(fs::read(repo.join("docs/doc.md")).unwrap(), incoming);
    assert_eq!(fs::read(repo.join("notes.md")).unwrap(), prose);
    assert_eq!(git(&["show", ":notes.md"]), stored_prose);
    assert_eq!(fs::read(repo.join("docs/also.md")).unwrap(), stored_prose);
    assert_eq!(git(&["status", "--porcelain"]), b"");
}

#[test]
fn smudge_anchors_a_stored_config_symlink_beside_its_name() {
    let dir = tempdir().unwrap();
    let repo = dir.path();
    let git = |args: &[&str]| {
        Command::new("git")
            .current_dir(repo)
            .args(args)
            .assert()
            .success()
            .get_output()
            .stdout
            .clone()
    };
    git(&["init", "-q"]);
    // Git's own line-ending conversion is independent of the smudge filter.
    fs::write(repo.join(".gitattributes"), "project/keep.md -text\n").unwrap();
    fs::create_dir(repo.join("project")).unwrap();
    fs::create_dir(repo.join("shared")).unwrap();
    fs::write(repo.join("project/keep.md"), "#   Keep\n").unwrap();
    fs::write(
        repo.join("shared/settings.toml"),
        "[format]\nexclude = [\"/keep.md\"]\n",
    )
    .unwrap();
    git(&["add", ".gitattributes", "shared", "project"]);
    // Stage a Git symlink without requiring the operating system to create one.
    let link = Command::new("git")
        .current_dir(repo)
        .args(["hash-object", "-w", "--stdin"])
        .write_stdin("../shared/settings.toml")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let oid = std::str::from_utf8(&link).unwrap().trim();
    git(&[
        "update-index",
        "--add",
        "--cacheinfo",
        "120000",
        oid,
        "project/yamark.toml",
    ]);
    let tree = git(&["write-tree"]);
    Command::cargo_bin("yamark")
        .unwrap()
        .current_dir(repo)
        .args([
            "git-filter",
            "smudge",
            "--source-tree",
            std::str::from_utf8(&tree).unwrap().trim(),
            "--stdin-filename",
            "project/keep.md",
        ])
        .write_stdin("#   Keep\n")
        .assert()
        .success()
        .stdout("#   Keep\n")
        .stderr("");
    Command::cargo_bin("yamark")
        .unwrap()
        .current_dir(repo)
        .args(["git-filter", "setup"])
        .assert()
        .success();
    assert_eq!(
        git(&["cat-file", "--filters", ":project/keep.md"]),
        b"#   Keep\n"
    );
}

#[test]
fn check_and_smudge_exclude_a_blob_after_its_directory_is_deleted() {
    let tmp = tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let nested = repo.join("docs");
    fs::create_dir_all(&nested).unwrap();
    let git = |args: &[&str]| {
        Command::new("git")
            .current_dir(&repo)
            .args(args)
            .assert()
            .success()
    };
    let utf16 = [0xff, 0xfe, b'#', 0, b'\n', 0];
    fs::write(repo.join(".gitattributes"), "*.md -text filter=yamark-md\n").unwrap();
    fs::write(
        nested.join("yamark.toml"),
        "[format]\nexclude = ['keep.md']\n",
    )
    .unwrap();
    fs::write(nested.join("keep.md"), utf16).unwrap();
    git(&["init", "-q"]);
    git(&["add", "."]);
    git(&[
        "-c",
        "user.name=Tester",
        "-c",
        "user.email=test@example.test",
        "-c",
        "commit.gpgSign=false",
        "commit",
        "-qm",
        "fixture",
    ]);
    Command::cargo_bin("yamark")
        .unwrap()
        .current_dir(&repo)
        .args(["git-filter", "setup"])
        .assert()
        .success();
    fs::remove_dir_all(nested).unwrap();

    // On case-insensitive volumes Git retains the worktree spelling supplied
    // here, while canonicalization may restore the directory entry's case.
    let alias = tmp.path().join("REPO");
    let worktree = if alias.is_dir() { &alias } else { &repo };
    Command::cargo_bin("yamark")
        .unwrap()
        .current_dir(&repo)
        .env("GIT_WORK_TREE", worktree)
        .args(["git-filter", "check"])
        .assert()
        .success()
        .stderr("");
    git(&["cat-file", "--filters", ":docs/keep.md"]).stdout(utf16.to_vec());
}

fn check_git_filter_paths(paths: &[&str]) {
    let dir = tempdir().unwrap();
    let git = |args: &[&str]| {
        Command::new("git")
            .current_dir(dir.path())
            .args(args)
            .assert()
            .success()
            .get_output()
            .stdout
            .clone()
    };
    git(&["init", "-q"]);
    git(&["config", "user.name", "Git Filter Test"]);
    git(&["config", "user.email", "git-filter@example.test"]);
    git(&["config", "commit.gpgSign", "false"]);
    git(&["config", "core.autocrlf", "false"]);
    git(&["config", "core.quotePath", "true"]);
    for path in paths {
        fs::write(dir.path().join(path), "First sentence. Second sentence?\n").unwrap();
    }
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "fixture"]);
    Command::cargo_bin("yamark")
        .unwrap()
        .current_dir(dir.path())
        .args(["git-filter", "adopt", "--markdown-wrap-at-column", "32"])
        .assert()
        .success()
        .stderr("");
    for path in paths {
        assert_eq!(
            git(&["show", &format!(":{path}")]),
            b"First sentence.\nSecond sentence?\n"
        );
        assert_eq!(
            fs::read_to_string(dir.path().join(path)).unwrap(),
            "First sentence. Second sentence?\n"
        );
    }
}
