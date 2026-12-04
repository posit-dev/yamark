use std::fs;
use std::path::Path;

use assert_cmd::Command;
use tempfile::tempdir;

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
    let names = ["one.md", "two.md", "three.md"];
    fs::write(root.join("yamark.toml"), "[format]\nexclude = ['two.md']\n").unwrap();
    for name in names {
        fs::write(root.join(name), b"First sentence.\nSecond sentence?\n").unwrap();
    }
    git(&["add", "."]);
    Command::cargo_bin("yamark")
        .unwrap()
        .current_dir(root)
        .args(["git-filter", "setup"])
        .assert()
        .success();

    let trace_dir = tempdir().unwrap();
    let checkout = |files: &[&str], trace: &Path| {
        for name in files {
            fs::remove_file(root.join(name)).unwrap();
        }
        Command::new("git")
            .current_dir(root)
            .env("GIT_TRACE2_EVENT", trace)
            .args(["checkout-index", "--"])
            .args(files)
            .assert()
            .success();
        fs::read_to_string(trace)
            .unwrap()
            .lines()
            .map(|event| serde_json::from_str::<serde_json::Value>(event).unwrap())
            .filter(|event| event["event"] == "start")
            .count()
    };
    let single = checkout(&names[..1], &trace_dir.path().join("single.jsonl"));
    let multiple = checkout(&names, &trace_dir.path().join("multiple.jsonl"));
    assert!(single > 0);
    assert_eq!(
        multiple, single,
        "extra Git processes for files sharing a config"
    );
    for name in names {
        let expected = if name == "two.md" {
            "First sentence.\nSecond sentence?\n"
        } else {
            "First sentence. Second sentence?\n"
        };
        assert_eq!(fs::read_to_string(root.join(name)).unwrap(), expected);
    }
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
    git(&["add", "."]);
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
