use std::collections::BTreeMap;
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};

use assert_cmd::Command;

#[path = "support/symlink.rs"]
mod symlink;

#[derive(Default)]
struct Case {
    args: String,
    git_command: bool,
    env: BTreeMap<String, String>,
    stdin: String,
    stdout: String,
    stderr: String,
    status: i32,
    git_fixture: Option<serde_json::Value>,
    git_status: Option<String>,
    git_index: Option<BTreeMap<String, String>>,
    git_worktree: Option<BTreeMap<String, String>>,
}

#[test]
fn cli_cases() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases");
    let cases = fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().and_then(|value| value.to_str()) == Some("case"))
        .collect::<Vec<_>>();
    let filter = match std::env::var("YAMARK_CASE") {
        Ok(value) => Some(value),
        Err(std::env::VarError::NotPresent) => None,
        Err(error) => panic!("cannot read YAMARK_CASE: {error}"),
    };
    let cases = select_cases(cases, filter.as_deref()).unwrap_or_else(|error| panic!("{error}"));
    if let Some(filter) = filter.as_deref().filter(|value| !value.is_empty()) {
        eprintln!("YAMARK_CASE={filter:?}: selected {} CLI cases", cases.len());
    }

    for path in cases {
        run_transcript(&path);
    }
}

#[test]
fn git_transcripts_are_confined_to_the_fixture() {
    let caller = tempfile::tempdir().unwrap();
    let global = tempfile::NamedTempFile::new().unwrap();
    fs::write(
        global.path(),
        "[filter \"yamark-md\"]\nclean = git hash-object --stdin\n",
    )
    .unwrap();
    for case in [
        "git_filter_check_committed_selection",
        "git_filter_adopt_lf.case",
    ] {
        let result = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "cli_cases"])
            .env("YAMARK_CASE", case)
            .env("GIT_DIR", caller.path().join(".git"))
            .env("GIT_WORK_TREE", caller.path())
            .env("GIT_INDEX_FILE", caller.path().join("index"))
            .env("GIT_CONFIG_GLOBAL", global.path())
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "filter.yamark-md.clean")
            .env("GIT_CONFIG_VALUE_0", "cat")
            .env("GIT_CONFIG_PARAMETERS", "'filter.yamark-md.clean'='cat'")
            .assert();
        assert_eq!(fs::read_dir(caller.path()).unwrap().count(), 0);
        result.success();
    }
}

fn run_transcript(path: &Path) {
    let cases = parse_cases(&fs::read_to_string(path).unwrap());
    let (repo, cwd) = if let Some(fixture) = &cases[0].git_fixture {
        if !cfg!(unix) && fixture.get("unix-index-files").is_some() {
            return;
        }
        let Some(repo) = create_git_fixture(fixture) else {
            return;
        };
        let cwd = repo.path().join(fixture["cwd"].as_str().unwrap_or("."));
        (Some(repo), Some(cwd))
    } else {
        (None, None)
    };
    for case in cases {
        let mut command = if case.git_command {
            assert!(repo.is_some(), "git-args needs git-fixture");
            Command::new("git")
        } else {
            Command::cargo_bin("yamark").unwrap()
        };
        if let Some(cwd) = &cwd {
            command = in_fixture(command, cwd);
        }
        for (key, value) in &case.env {
            if value == "{{repo}}"
                && let Some(repo) = &repo
            {
                command.env(key, repo.path());
            } else {
                command.env(key, value);
            }
        }
        command.args(split_args(&case.args));
        command.write_stdin(case.stdin);
        command.env("NO_COLOR", "1");
        let assert = command.assert().code(case.status);
        let output = assert.get_output();
        assert_eq!(
            redact_repo(&output.stdout, repo.as_ref()),
            case.stdout,
            "stdout mismatch in {}",
            path.display()
        );
        assert_eq!(
            redact_repo(&output.stderr, repo.as_ref()),
            case.stderr,
            "stderr mismatch in {}",
            path.display()
        );
        if let Some(expected) = case.git_status {
            let repo = repo.as_ref().expect("git-status needs git-fixture");
            in_fixture(Command::new("git"), repo.path())
                .args(["status", "--porcelain"])
                .assert()
                .success()
                .stdout(expected)
                .stderr("");
        }
        if let Some(files) = case.git_index {
            let repo = repo.as_ref().expect("git-index needs git-fixture");
            for (name, expected) in files {
                in_fixture(Command::new("git"), repo.path())
                    .arg("show")
                    .arg(format!(":{name}"))
                    .assert()
                    .success()
                    .stdout(expected)
                    .stderr("");
            }
        }
        if let Some(files) = case.git_worktree {
            let repo = repo.as_ref().expect("git-worktree needs git-fixture");
            for (name, expected) in files {
                assert_eq!(
                    fs::read(repo.path().join(&name)).unwrap(),
                    expected.as_bytes(),
                    "working-tree bytes mismatch in {} for {name}",
                    path.display()
                );
            }
        }
    }
}

fn select_cases(mut cases: Vec<PathBuf>, filter: Option<&str>) -> Result<Vec<PathBuf>, String> {
    cases.sort();
    if let Some(filter) = filter.filter(|value| !value.is_empty()) {
        cases.retain(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.contains(filter))
        });
        if cases.is_empty() {
            return Err(format!(
                "YAMARK_CASE={filter:?} did not match any .case filename in tests/cases"
            ));
        }
    }
    Ok(cases)
}

#[test]
fn case_selection_without_filter_is_sorted() {
    let cases = vec![
        PathBuf::from("yaml_scalar.case"),
        PathBuf::from("markdown.case"),
    ];
    let expected = vec![
        PathBuf::from("markdown.case"),
        PathBuf::from("yaml_scalar.case"),
    ];
    assert_eq!(select_cases(cases.clone(), None).unwrap(), expected);
    assert_eq!(select_cases(cases, Some("")).unwrap(), expected);
}

#[test]
fn case_selection_matches_filename_substrings() {
    let cases = vec![
        PathBuf::from("yaml_scalar.case"),
        PathBuf::from("markdown.case"),
        PathBuf::from("yaml_flow.case"),
    ];
    assert_eq!(
        select_cases(cases.clone(), Some("yaml_")).unwrap(),
        vec![
            PathBuf::from("yaml_flow.case"),
            PathBuf::from("yaml_scalar.case")
        ]
    );
    assert_eq!(
        select_cases(cases, Some("yaml_scalar.case")).unwrap(),
        vec![PathBuf::from("yaml_scalar.case")]
    );
}

#[test]
fn case_selection_ignores_parent_directory_names() {
    let cases = vec![Path::new("yaml_checkout").join("markdown.case")];
    assert!(select_cases(cases, Some("yaml_")).is_err());
}

#[test]
fn case_selection_rejects_unmatched_filters() {
    for filter in ["no_such_case", "YAML", "yaml_*"] {
        let cases = vec![PathBuf::from("yaml_scalar.case")];
        assert_eq!(
            select_cases(cases, Some(filter)).unwrap_err(),
            format!("YAMARK_CASE={filter:?} did not match any .case filename in tests/cases")
        );
    }
}

fn in_fixture(mut command: Command, cwd: &Path) -> Command {
    command.current_dir(cwd);
    // Hooks and Git plumbing can export paths into the caller's repository.
    // Discover the fixture from its cwd and leave the caller's -c options behind.
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_IMPLICIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_QUARANTINE_PATH",
        "GIT_CONFIG",
        "GIT_CONFIG_COUNT",
        "GIT_CONFIG_PARAMETERS",
        "GIT_PREFIX",
        "GIT_NAMESPACE",
        "GIT_GRAFT_FILE",
        "GIT_REPLACE_REF_BASE",
        "GIT_SHALLOW_FILE",
    ] {
        command.env_remove(key);
    }
    command
}

fn create_git_fixture(fixture: &serde_json::Value) -> Option<tempfile::TempDir> {
    let repo = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        in_fixture(Command::new("git"), repo.path())
            .args(args)
            .assert()
            .success();
    };
    git(&["init", "-q"]);
    let case_insensitive = repo.path().join(".GIT").is_dir();
    if fixture["requires-case-insensitive"] == true && !case_insensitive {
        return None;
    }
    git(&["config", "user.name", "CLI Case"]);
    git(&["config", "user.email", "cli-case@example.test"]);
    git(&["config", "commit.gpgSign", "false"]);
    for (key, value) in fixture["config"].as_object().unwrap() {
        git(&["config", key, value.as_str().unwrap()]);
    }
    for (name, contents) in fixture["files"].as_object().unwrap() {
        let path = repo.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents.as_str().unwrap()).unwrap();
    }
    #[cfg(unix)]
    if let Some(files) = fixture.get("unix-index-files") {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;

        for file in files.as_array().unwrap() {
            let bytes: Vec<u8> = serde_json::from_value(file["name_bytes"].clone()).unwrap();
            let path = OsString::from_vec(bytes);
            let hash = in_fixture(Command::new("git"), repo.path())
                .args(["hash-object", "-w", "--stdin"])
                .write_stdin(file["contents"].as_str().unwrap())
                .assert()
                .success()
                .get_output()
                .stdout
                .clone();
            let hash = String::from_utf8(hash).unwrap();
            in_fixture(Command::new("git"), repo.path())
                .args(["update-index", "--add", "--cacheinfo", "100644"])
                .arg(hash.trim())
                .arg(&path)
                .assert()
                .success();
            in_fixture(Command::new("git"), repo.path())
                .args(["update-index", "--skip-worktree", "--"])
                .arg(path)
                .assert()
                .success();
        }
    }
    // Seed the fixture's Markdown blobs before exercising the filter.
    git(&[
        "-c",
        "filter.yamark-md.clean=",
        "-c",
        "filter.yamark-md.process=",
        "-c",
        "filter.yamark-md.required=false",
        "add",
        ".",
    ]);
    if let Some(links) = fixture.get("symlinks") {
        for (name, target) in links.as_object().unwrap() {
            let link = repo.path().join(name);
            let target = repo.path().join(target.as_str().unwrap());
            if !symlink::make_symlink(&target, &link) {
                return None;
            }
            if fixture["track-symlinks"] == true {
                git(&["add", "--", name]);
            }
        }
    }
    git(&["commit", "-q", "-m", "fixture"]);
    if let Some(commands) = fixture.get("git-after-commit") {
        for args in commands.as_array().unwrap() {
            let args: Vec<&str> = args
                .as_array()
                .unwrap()
                .iter()
                .map(|arg| arg.as_str().unwrap())
                .collect();
            git(&args);
        }
    }
    Some(repo)
}

fn redact_repo(bytes: &[u8], repo: Option<&tempfile::TempDir>) -> String {
    let text = String::from_utf8_lossy(bytes).into_owned();
    let Some(repo) = repo else { return text };
    let root = repo.path().canonicalize().unwrap();
    let text = text.replace(root.to_str().unwrap(), "{{repo}}");
    let root = root.to_str().unwrap().trim_start_matches(r"\\?\");
    let text = text
        .replace(root, "{{repo}}")
        .replace(&root.replace('\\', "/"), "{{repo}}");
    // On Windows Path::join inserts a backslash between Git's
    // slash-separated root and the relative path to info/attributes.
    if cfg!(windows) {
        text.replace(r"{{repo}}\", "{{repo}}/")
    } else {
        text
    }
}

fn parse_cases(input: &str) -> Vec<Case> {
    let mut cases = Vec::new();
    let mut case = Case::default();
    let mut section = String::new();
    let mut body = String::new();

    for line in input.lines() {
        if let Some(name) = line.strip_prefix("-- ") {
            flush(&mut case, &section, &body);
            section = name.trim().to_owned();
            if section == "next" {
                cases.push(std::mem::take(&mut case));
                section.clear();
            }
            body.clear();
        } else {
            body.push_str(line);
            body.push('\n');
        }
    }
    flush(&mut case, &section, &body);
    cases.push(case);
    cases
}

fn flush(case: &mut Case, section: &str, body: &str) {
    let value = body.strip_suffix('\n').unwrap_or(body);
    match section {
        "args" | "git-args" => {
            case.git_command = section == "git-args";
            case.args = value.to_owned();
        }
        "env" => case.env = serde_json::from_str(value).unwrap(),
        "stdin" => case.stdin = body.to_owned(),
        "stdout" => case.stdout = body.to_owned(),
        "stderr" => case.stderr = body.to_owned(),
        "status" => case.status = value.trim().parse().unwrap(),
        "stdout-template" => case.stdout = render_output_template(value),
        "stderr-template" => case.stderr = render_output_template(value),
        "git-fixture" => case.git_fixture = Some(serde_json::from_str(value).unwrap()),
        "git-status" => case.git_status = Some(body.to_owned()),
        "git-index" => case.git_index = Some(serde_json::from_str(value).unwrap()),
        "git-worktree" => case.git_worktree = Some(serde_json::from_str(value).unwrap()),
        "" => {}
        other => panic!("unknown case section {other}"),
    }
}

fn render_output_template(json: &str) -> String {
    let binary = assert_cmd::cargo::cargo_bin("yamark");
    let name = binary.file_name().unwrap().to_str().unwrap();
    let mut output = String::new();
    for line in serde_json::from_str::<Vec<String>>(json).unwrap() {
        let line = match line.strip_prefix("{{debug-only}}") {
            Some(_) if !cfg!(debug_assertions) => continue,
            Some(line) => line,
            None => &line,
        };
        let line = line
            .replace("{{exe}}", name)
            .replace("{{sep}}", std::path::MAIN_SEPARATOR_STR);
        writeln!(output, "{line}").unwrap();
    }
    output
}

fn split_args(input: &str) -> Vec<String> {
    input.split_whitespace().map(ToOwned::to_owned).collect()
}
