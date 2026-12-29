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
    stdin: String,
    stdout: String,
    stderr: String,
    status: i32,
    git_fixture: Option<serde_json::Value>,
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
        let case = parse_case(&fs::read_to_string(&path).unwrap());
        let repo = case.git_fixture.as_ref().map(create_git_fixture);
        let mut command = Command::cargo_bin("yamark").unwrap();
        if let (Some(repo), Some(fixture)) = (&repo, &case.git_fixture) {
            if let Some(links) = fixture.get("symlinks")
                && !links.as_object().unwrap().iter().all(|(name, target)| {
                    let target = repo.path().join(target.as_str().unwrap());
                    symlink::make_symlink(&target, &repo.path().join(name))
                })
            {
                continue;
            }
            let cwd = fixture["cwd"].as_str().unwrap_or(".");
            command.current_dir(repo.path().join(cwd));
        }
        let args = split_args(&case.args);
        // Reuse the exact command and its working directory. Unchanged
        // transcripts already exercise the second input on the first run.
        let check_yaml_again = case.status == 0
            && !case.stdout.is_empty()
            && case.stdin != case.stdout
            && args.first().is_some_and(|arg| arg == "format")
            && args.windows(2).any(|pair| {
                pair[0] == "--stdin-file-path"
                    && (pair[1].ends_with(".yaml") || pair[1].ends_with(".yml"))
            });
        command.args(args);
        command.write_stdin(case.stdin);
        command.env("NO_COLOR", "1");
        let assert = command.assert().code(case.status);
        let output = assert.get_output();
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            case.stdout,
            "stdout mismatch in {}",
            path.display()
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stderr),
            case.stderr,
            "stderr mismatch in {}",
            path.display()
        );
        if check_yaml_again {
            let repeated = command
                .write_stdin(case.stdout.as_bytes())
                .assert()
                .success();
            assert_eq!(
                std::str::from_utf8(&repeated.get_output().stdout).unwrap(),
                case.stdout,
                "second pass changed {}",
                path.display()
            );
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

fn create_git_fixture(fixture: &serde_json::Value) -> tempfile::TempDir {
    let repo = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        Command::new("git")
            .current_dir(repo.path())
            .args(args)
            .assert()
            .success();
    };
    git(&["init", "-q"]);
    for (key, value) in fixture["config"].as_object().unwrap() {
        git(&["config", key, value.as_str().unwrap()]);
    }
    for (name, contents) in fixture["files"].as_object().unwrap() {
        let path = repo.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents.as_str().unwrap()).unwrap();
    }
    repo
}

fn parse_case(input: &str) -> Case {
    let mut case = Case {
        status: 0,
        ..Case::default()
    };
    let mut section = String::new();
    let mut body = String::new();

    for line in input.lines() {
        if let Some(name) = line.strip_prefix("-- ") {
            flush(&mut case, &section, &body);
            section = name.trim().to_owned();
            body.clear();
        } else {
            body.push_str(line);
            body.push('\n');
        }
    }
    flush(&mut case, &section, &body);
    case
}

fn flush(case: &mut Case, section: &str, body: &str) {
    let value = body.strip_suffix('\n').unwrap_or(body);
    match section {
        "args" => case.args = value.to_owned(),
        "stdin" => case.stdin = body.to_owned(),
        "stdout" => case.stdout = body.to_owned(),
        "stderr" => case.stderr = body.to_owned(),
        "status" => case.status = value.trim().parse().unwrap(),
        "stdout-template" => case.stdout = render_output_template(value),
        "stderr-template" => case.stderr = render_output_template(value),
        "git-fixture" => case.git_fixture = Some(serde_json::from_str(value).unwrap()),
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
