use std::fs;
use std::path::Path;

use assert_cmd::Command;
use tempfile::tempdir;

#[path = "support/symlink.rs"]
mod symlink;

#[test]
fn default_filters_reuse_configuration_for_files_in_one_directory() {
    let repo = tempdir().unwrap();
    let root = repo.path();
    let git = |args: &[&str]| {
        Command::new("git")
            .current_dir(root)
            .args(args)
            .assert()
            .success();
    };
    git(&["init", "-q"]);
    git(&["config", "core.autocrlf", "false"]);
    let names = ["docs[1]/one.md", "docs[1]/two.md", "docs[1]/three.QmD"];
    fs::create_dir(root.join("docs[1]")).unwrap();
    fs::write(root.join(".gitattributes"), "*.QmD filter=yamark-md\n").unwrap();
    fs::write(root.join("yamark.toml"), "[format]\nexclude = ['two.md']\n").unwrap();
    for name in names {
        fs::write(root.join(name), b"First sentence.\nSecond sentence?\n").unwrap();
    }
    git(&["add", "-f", "--", "."]);
    Command::cargo_bin("yamark")
        .unwrap()
        .current_dir(root)
        .args(["git-filter", "setup"])
        .assert()
        .success();

    let exe = Path::new(env!("CARGO_BIN_EXE_yamark"));
    let git_starts = |command: &mut Command, bin_directory: &Path| {
        let trace_dir = tempdir().unwrap();
        let trace = trace_dir.path().join("events.jsonl");
        let inherited = std::env::var_os("PATH").unwrap();
        let path = std::env::join_paths(
            std::iter::once(bin_directory.to_owned()).chain(std::env::split_paths(&inherited)),
        )
        .unwrap();
        command
            .current_dir(root)
            .env("GIT_TRACE2_EVENT", &trace)
            .env("PATH", path)
            .assert()
            .success();
        fs::read_to_string(trace)
            .unwrap()
            .lines()
            .map(|event| serde_json::from_str::<serde_json::Value>(event).unwrap())
            .filter(|event| event["event"] == "start")
            .count()
    };
    let checkout = |files: &[&str], bin: &Path| {
        for name in files {
            fs::remove_file(root.join(name)).unwrap();
        }
        git_starts(
            Command::new("git")
                .args(["checkout-index", "--"])
                .args(files),
            bin,
        )
    };
    let hash = |files: &[&str], bin: &Path| {
        git_starts(
            Command::new("git")
                .args(["hash-object", "--stdin-paths"])
                .write_stdin(format!("{}\n", files.join("\n"))),
            bin,
        )
    };
    let assert_reuse = |bin: &Path| {
        let single = checkout(&names[..1], bin);
        let pair = checkout(&names[..2], bin);
        let multiple = checkout(&names, bin);
        assert!(single > 0);
        assert!(pair <= single + 1, "expected at most one sibling lookup");
        assert_eq!(
            multiple, pair,
            "extra Git processes for files sharing a config"
        );
        assert_eq!(
            hash(&names, bin),
            hash(&names[..1], bin),
            "extra Git processes for clean"
        );
    };
    assert_reuse(exe.parent().unwrap());
    git(&[
        "config",
        "filter.yamark-md.clean",
        "yamark git-filter clean --stdin-filename %f",
    ]);
    git(&[
        "config",
        "filter.yamark-md.smudge",
        "yamark git-filter smudge --stdin-filename %f --markdown-wrap-at-column 72",
    ]);
    assert_reuse(exe.parent().unwrap());
    let links = tempfile::Builder::new()
        .prefix("yamark bin ")
        .tempdir()
        .unwrap();
    if symlink::make_symlink(exe, &links.path().join(exe.file_name().unwrap())) {
        assert_reuse(links.path());
    }
    for name in names {
        let expected = if name.ends_with("two.md") {
            "First sentence.\nSecond sentence?\n"
        } else {
            "First sentence. Second sentence?\n"
        };
        assert_eq!(fs::read_to_string(root.join(name)).unwrap(), expected);
    }

    // The same command spelling can resolve to a local wrapper.
    let alternate = tempdir().unwrap();
    let wrapper = alternate.path().join("yamark");
    fs::write(&wrapper, "#!/bin/sh\nprintf 'Separate driver\\n'\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
    }
    checkout(&names[..1], alternate.path());
    assert_eq!(fs::read(root.join(names[0])).unwrap(), b"Separate driver\n");
}

#[test]
fn restore_preserves_a_file_excluded_by_a_personal_config() {
    let repo = tempdir().unwrap();
    let root = repo.path();
    let file = root.join("NEWS.md");
    let original = b"\xff\xfe#\0 \0N\0\n\0";
    let git = |args: &[&str]| {
        Command::new("git")
            .current_dir(root)
            .args(args)
            .assert()
            .success()
    };
    git(&["init", "-q"]);
    git(&["config", "core.hooksPath", ".git/no-hooks"]);
    git(&["config", "user.name", "Git Filter Test"]);
    git(&["config", "user.email", "git-filter@example.test"]);
    git(&["config", "commit.gpgSign", "false"]);
    fs::write(root.join(".git/info/exclude"), "/yamark.toml\n").unwrap();
    fs::write(
        root.join("yamark.toml"),
        "[format]\nexclude = ['NEWS.md']\n",
    )
    .unwrap();
    fs::write(&file, original).unwrap();
    Command::cargo_bin("yamark")
        .unwrap()
        .current_dir(root)
        .args(["git-filter", "setup"])
        .assert()
        .success();
    git(&["add", "-f", "--", "NEWS.md"]);
    git(&["commit", "-qm", "add excluded file"]);
    assert_eq!(git(&["show", "HEAD:NEWS.md"]).get_output().stdout, original);
    fs::remove_file(&file).unwrap();
    git(&["restore", "--", "NEWS.md"]);
    assert_eq!(fs::read(file).unwrap(), original);
}

#[test]
fn an_unmerged_config_preserves_utf16_on_checkout_from_the_index() {
    let repo = tempdir().unwrap();
    let root = repo.path();
    let git = |args: &[&str]| {
        Command::new("git")
            .current_dir(root)
            .args(args)
            .assert()
            .success()
            .get_output()
            .stdout
            .clone()
    };
    git(&["init", "-q"]);
    git(&["config", "core.autocrlf", "false"]);
    let original = [0xff, 0xfe, b'#', 0, b' ', 0, b'1', 0, b'\n', 0];
    fs::write(root.join("doc.md"), original).unwrap();
    fs::write(root.join("yamark.toml"), "[format]\nexclude = ['doc.md']\n").unwrap();
    git(&["add", "-f", "--", "doc.md", "yamark.toml"]);
    let oid = String::from_utf8(git(&["rev-parse", ":yamark.toml"])).unwrap();
    git(&["update-index", "--force-remove", "yamark.toml"]);
    // An add/add conflict has no stage zero for the config. Both stages
    // exclude doc.md, even though they differ on a second path.
    let theirs = Command::new("git")
        .current_dir(root)
        .args(["hash-object", "-w", "--stdin"])
        .write_stdin("[format]\nexclude = ['doc.md', 'also.md']\n")
        .assert()
        .success();
    let theirs = std::str::from_utf8(&theirs.get_output().stdout).unwrap();
    Command::new("git")
        .current_dir(root)
        .args(["update-index", "--index-info"])
        .write_stdin(format!(
            "100644 {} 2\tyamark.toml\n100644 {} 3\tyamark.toml\n",
            oid.trim(),
            theirs.trim()
        ))
        .assert()
        .success();
    Command::cargo_bin("yamark")
        .unwrap()
        .current_dir(root)
        .args(["git-filter", "setup"])
        .assert()
        .success();
    let output = String::from_utf8(git(&["checkout-index", "--temp", "--", "doc.md"])).unwrap();
    let temporary = output.strip_suffix("\tdoc.md\n").unwrap();
    assert_eq!(fs::read(root.join(temporary)).unwrap(), original);
}

#[test]
fn adoption_and_join_batch_worktree_conversions() {
    for action in ["adopt", "join"] {
        let count_checkouts = |files: &[&str]| {
            let repo = tempdir().unwrap();
            let root = repo.path();
            if action == "join" {
                fs::write(root.join(".gitattributes"), "*.md filter=yamark-md\n").unwrap();
            }
            for name in files {
                fs::write(root.join(name), "First sentence.\nSecond sentence?\n").unwrap();
            }
            commit_files(root);

            let traces = tempdir().unwrap();
            let trace = traces.path().join("filter-events.jsonl");
            Command::cargo_bin("yamark")
                .unwrap()
                .current_dir(root)
                .env("GIT_TRACE2_EVENT", &trace)
                .args(["git-filter", action])
                .assert()
                .success();
            for name in files {
                assert_eq!(
                    fs::read(root.join(name)).unwrap(),
                    b"First sentence. Second sentence?\n"
                );
            }
            fs::read_to_string(trace)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
                .filter(|event| {
                    // Count Git checkout invocations, including filtered blob
                    // reads. Later status checks may run a clean filter when
                    // Git considers an entry racily clean on this filesystem.
                    if event["event"] != "start" {
                        return false;
                    }
                    let args = event["argv"].as_array().unwrap();
                    args.iter().any(|arg| arg == "checkout-index")
                        || (args.iter().any(|arg| arg == "cat-file")
                            && args.iter().any(|arg| arg == "--filters"))
                })
                .count()
        };

        let one = count_checkouts(&["one.md"]);
        let three = count_checkouts(&["one.md", "two.md", "three.md"]);
        assert!(one > 0);
        assert_eq!(
            three, one,
            "{action} dispatched new checkouts for additional targets"
        );
    }
}

#[test]
fn failed_join_checkout_preserves_existing_files() {
    let dir = tempdir().unwrap();
    let repo = dir.path();
    fs::write(repo.join(".gitattributes"), "*.md filter=yamark-md\n").unwrap();
    fs::write(repo.join("keep.md"), "# Keep\n").unwrap();
    commit_files(repo);
    Command::cargo_bin("yamark")
        .unwrap()
        .current_dir(repo)
        .args(["git-filter", "join", "--yamark"])
        .arg(repo.join("missing-yamark"))
        .assert()
        .failure();
    assert_eq!(fs::read(repo.join("keep.md")).unwrap(), b"# Keep\n");
}
fn commit_files(repo: &Path) {
    let git = |args: &[&str]| {
        Command::new("git")
            .current_dir(repo)
            .args(args)
            .assert()
            .success();
    };
    git(&["init", "-q"]);
    git(&["config", "user.name", "Git Filter Test"]);
    git(&["config", "user.email", "git-filter@example.test"]);
    git(&["config", "commit.gpgSign", "false"]);
    git(&["config", "core.autocrlf", "false"]);
    git(&["add", "."]);
    git(&["commit", "-qm", "fixture"]);
}
