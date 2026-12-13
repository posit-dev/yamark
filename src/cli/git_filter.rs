//! Stateless Git clean/smudge conversion, local setup, and committed checks.

mod attributes;
mod process;

use std::env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Subcommand;

use super::{parse_positive_usize, read_stdin_utf8, write_stdout};
use crate::config::Config;
use crate::core::document::{FormatOptions, MarkdownWrap};
use crate::workspace::{FormatExecutionOptions, format_source_with_config};
use attributes::{
    append_missing_attribute_lines, git_filter_attribute_patterns,
    remove_yamark_filter_attribute_lines,
};
use process::{git_stdout, git_stdout_bytes, run_git_config, unset_git_config_key};

#[derive(Debug, Subcommand)]
pub(super) enum GitFilterCommand {
    Clean {
        #[arg(long, allow_hyphen_values = true)]
        stdin_filename: PathBuf,
    },
    Smudge {
        #[arg(long, allow_hyphen_values = true)]
        stdin_filename: PathBuf,
        #[arg(long, default_value_t = 72, value_parser = parse_positive_usize)]
        markdown_wrap_at_column: usize,
    },
    #[command(about = "Check committed yamark Git filter blobs round-trip safely")]
    Check {
        #[arg(
            long,
            value_name = "PATH",
            help = "Repository path; defaults to the current repository"
        )]
        repo: Option<PathBuf>,
        #[arg(
            long,
            default_value_t = 72,
            value_parser = parse_positive_usize,
            help = "Working-tree column width used by the smudge filter"
        )]
        markdown_wrap_at_column: usize,
    },
    #[command(about = "Configure the yamark Git filter in a repository")]
    Setup {
        #[arg(
            long,
            value_name = "PATH",
            help = "Repository path; defaults to the current repository"
        )]
        repo: Option<PathBuf>,
        #[arg(
            long,
            value_name = "PATH",
            help = "Yamark executable stored in the filter command; defaults to this executable"
        )]
        yamark: Option<PathBuf>,
        #[arg(
            long,
            default_value_t = 72,
            value_parser = parse_positive_usize,
            help = "Working-tree column width used by the smudge filter"
        )]
        markdown_wrap_at_column: usize,
        #[arg(
            value_name = "PATHS",
            help = "Specific Markdown paths to filter; defaults to Markdown file patterns"
        )]
        paths: Vec<PathBuf>,
    },
    #[command(about = "Remove the local yamark Git filter setup from a repository")]
    Teardown {
        #[arg(
            long,
            value_name = "PATH",
            help = "Repository path; defaults to the current repository"
        )]
        repo: Option<PathBuf>,
    },
}

pub(super) fn run(command: GitFilterCommand) -> ExitCode {
    match command {
        GitFilterCommand::Clean { stdin_filename } => {
            run_git_filter(stdin_filename, MarkdownWrap::Sentence)
        }
        GitFilterCommand::Smudge {
            stdin_filename,
            markdown_wrap_at_column,
        } => run_git_filter(
            stdin_filename,
            MarkdownWrap::Column(markdown_wrap_at_column),
        ),
        GitFilterCommand::Check {
            repo,
            markdown_wrap_at_column,
        } => run_git_filter_check(repo, markdown_wrap_at_column),
        GitFilterCommand::Setup {
            repo,
            yamark,
            markdown_wrap_at_column,
            paths,
        } => run_git_filter_setup(repo, yamark, markdown_wrap_at_column, paths),
        GitFilterCommand::Teardown { repo } => run_git_filter_teardown(repo),
    }
}

fn run_git_filter(path: PathBuf, wrap: MarkdownWrap) -> ExitCode {
    if crate::core::document::FileKind::for_path(&path) != crate::core::document::FileKind::Markdown
    {
        eprintln!("{}:1:1: error: unsupported Git filter path", path.display());
        return ExitCode::from(1);
    }
    let input = match read_stdin_utf8() {
        Ok(input) => input,
        Err(message) => {
            eprintln!("{}:1:1: error: {message}", path.display());
            return ExitCode::from(1);
        }
    };
    match format_git_filter_text(&path, input, wrap) {
        Ok(output) => write_stdout(&path, output.as_bytes()),
        Err(message) => {
            eprintln!("{message}");
            ExitCode::from(1)
        }
    }
}

fn run_git_filter_check(repo: Option<PathBuf>, width: usize) -> ExitCode {
    match check_git_filter(repo, width) {
        Ok(summary) => {
            println!("{summary}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::from(1)
        }
    }
}

fn run_git_filter_setup(
    repo: Option<PathBuf>,
    yamark: Option<PathBuf>,
    width: usize,
    paths: Vec<PathBuf>,
) -> ExitCode {
    match setup_git_filter(repo, yamark, width, paths) {
        Ok(summary) => {
            println!("{summary}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::from(1)
        }
    }
}

fn run_git_filter_teardown(repo: Option<PathBuf>) -> ExitCode {
    match teardown_git_filter(repo) {
        Ok(summary) => {
            println!("{summary}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::from(1)
        }
    }
}

fn setup_git_filter(
    repo: Option<PathBuf>,
    yamark: Option<PathBuf>,
    width: usize,
    paths: Vec<PathBuf>,
) -> Result<String, String> {
    let (repo_root, attributes_path) = git_filter_repo_paths(repo)?;
    configure_git_filter(&repo_root, yamark, width)?;

    let patterns = git_filter_attribute_patterns(&repo_root, paths)?;
    let added = append_missing_attribute_lines(&attributes_path, &patterns)?;
    Ok(format!(
        "Configured yamark Git filter in {}\nUpdated {} with {added} new attribute pattern(s)\n\nTo normalize tracked files, start with a clean worktree and index.\n  git add --renormalize .\n  git diff --cached\n\nUndo:\n  Bypass the clean filter for one file:\n    git -c filter.yamark-md.clean=cat add <path>\n  Permanently remove this local setup:\n    yamark git-filter teardown\n\nPer-file control:\n  Add later Git attribute lines to .git/info/attributes:\n    NEWS.md -filter\n  Then use the normal formatter for that file, for example:\n    yamark format --wrap {width} NEWS.md\n  Use <!-- fmt: skip file --> inside a Markdown file to leave its contents untouched.",
        repo_root.display(),
        attributes_path.display(),
    ))
}

fn check_git_filter(repo: Option<PathBuf>, width: usize) -> Result<String, String> {
    let (repo_root, _) = git_filter_repo_paths(repo)?;
    // Capture one tree so a moving HEAD, staged edits, or an incomplete
    // checkout cannot change the tracked attributes or blobs being checked.
    let tree = git_stdout(&repo_root, ["rev-parse", "--verify", "HEAD^{tree}"])?;
    let targets = committed_yamark_filter_blobs(&repo_root, tree.trim())?;
    if targets.is_empty() {
        return Err("no committed Markdown files match filter=yamark-md".to_owned());
    }
    let mut failures = Vec::new();
    for (path, oid) in &targets {
        let bytes = git_stdout_bytes(&repo_root, ["cat-file", "blob", oid])?;
        let blob = super::decode_utf8(bytes)
            .map_err(|err| format!("{}:1:1: error: {err}", path.display()))?;
        let smudged = format_git_filter_text(path, blob.clone(), MarkdownWrap::Column(width))?;
        let cleaned = format_git_filter_text(path, smudged, MarkdownWrap::Sentence)?;
        if cleaned != blob {
            failures.push(format!(
                "{}: roundtrip failure: clean(smudge(blob)) != blob",
                path.display()
            ));
        }
    }
    if !failures.is_empty() {
        return Err(failures.join("\n"));
    }
    Ok(format!(
        "yamark Git filter check passed for {} Markdown file(s).",
        targets.len()
    ))
}

fn teardown_git_filter(repo: Option<PathBuf>) -> Result<String, String> {
    let (repo_root, attributes_path) = git_filter_repo_paths(repo)?;
    let unset = unset_git_filter_config(&repo_root)?;
    let removed = remove_yamark_filter_attribute_lines(&attributes_path)?;
    Ok(format!(
        "Removed yamark Git filter setup from {}\nUnset {unset} local Git config value(s)\nRemoved {removed} yamark attribute pattern(s) from {}\n\nTracked files keep their current index content until staged again. Run:\n  git add --renormalize .\nif you want to restage them without the filter.",
        repo_root.display(),
        attributes_path.display(),
    ))
}

fn configure_git_filter(
    repo_root: &Path,
    yamark: Option<PathBuf>,
    width: usize,
) -> Result<(), String> {
    let yamark = match yamark {
        Some(path) => path,
        None => env::current_exe()
            .map_err(|err| format!("failed to locate current yamark executable: {err}"))?,
    };
    let yamark = shell_quote_path(&yamark)?;

    run_git_config(
        repo_root,
        "filter.yamark-md.clean",
        &format!("{yamark} git-filter clean --stdin-filename %f"),
    )?;
    run_git_config(
        repo_root,
        "filter.yamark-md.smudge",
        &format!(
            "{yamark} git-filter smudge --stdin-filename %f --markdown-wrap-at-column {width}"
        ),
    )?;
    run_git_config(repo_root, "filter.yamark-md.required", "true")
}

fn committed_yamark_filter_blobs(
    repo_root: &Path,
    tree: &str,
) -> Result<Vec<(PathBuf, String)>, String> {
    // NUL records preserve native filenames. Select only regular blobs, never
    // symlink targets or submodules. Git owns all attribute matching, including
    // local/global overrides; --source pins its tracked .gitattributes files.
    let tracked = git_stdout_bytes(repo_root, ["ls-tree", "-r", "-z", tree])?;
    let mut blobs = Vec::new();
    for record in tracked
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty())
    {
        let separator = record
            .iter()
            .position(|byte| *byte == b'\t')
            .ok_or("invalid git ls-tree record")?;
        let metadata = std::str::from_utf8(&record[..separator])
            .map_err(|err| format!("git tree metadata was not UTF-8: {err}"))?;
        let mut fields = metadata.split_whitespace();
        if !matches!(fields.next(), Some("100644" | "100755")) || fields.next() != Some("blob") {
            continue;
        }
        let oid = fields
            .next()
            .ok_or("missing blob ID in git ls-tree record")?;
        let path = &record[separator + 1..];
        #[cfg(unix)]
        let path = {
            use std::os::unix::ffi::OsStrExt;
            PathBuf::from(std::ffi::OsStr::from_bytes(path))
        };
        #[cfg(not(unix))]
        let path = PathBuf::from(
            std::str::from_utf8(path).map_err(|err| format!("git path was not UTF-8: {err}"))?,
        );
        if crate::core::document::FileKind::for_path(&path)
            != crate::core::document::FileKind::Markdown
        {
            continue;
        }
        let output = git_stdout_bytes(
            repo_root,
            [
                // The path came from the tree. Keep its spelling even on macOS.
                OsString::from("-c"),
                OsString::from("core.precomposeUnicode=false"),
                OsString::from("check-attr"),
                OsString::from(format!("--source={tree}")),
                OsString::from("-z"),
                OsString::from("filter"),
                OsString::from("--"),
                path.as_os_str().to_owned(),
            ],
        )?;
        if output.split(|byte| *byte == 0).nth(2) == Some(b"yamark-md") {
            blobs.push((path, oid.to_owned()));
        }
    }
    Ok(blobs)
}

fn format_git_filter_text(
    path: &Path,
    input: String,
    wrap: MarkdownWrap,
) -> Result<String, String> {
    // Git can invoke a filter before checking out the corresponding config.
    // Keep the codec a function of its input and explicit options: Git
    // attributes select paths, and document directives travel with the blob.
    let options = FormatOptions {
        markdown_wrap: wrap,
        markdown_compact_tables: true,
        respect_frontmatter_markdown_options: false,
        skip_embedded_formatters: true,
        ..FormatOptions::default()
    };
    let mut config = Config::default();
    config.format.allow_unknown_formatters = true;
    format_source_with_config(
        path,
        input,
        options,
        &config,
        FormatExecutionOptions {
            markdown_wrap_override: Some(wrap),
            ..FormatExecutionOptions::default()
        },
    )
    .map(|formatted| formatted.output)
    .map_err(|err| err.diagnostic.render())
}

fn unset_git_filter_config(repo_root: &Path) -> Result<usize, String> {
    [
        "filter.yamark-md.clean",
        "filter.yamark-md.smudge",
        "filter.yamark-md.required",
    ]
    .into_iter()
    .map(|key| unset_git_config_key(repo_root, key))
    .try_fold(0, |sum, removed| removed.map(|removed| sum + removed))
}

fn git_filter_repo_paths(repo: Option<PathBuf>) -> Result<(PathBuf, PathBuf), String> {
    let start = match repo {
        Some(repo) => repo,
        None => {
            env::current_dir().map_err(|err| format!("failed to read current directory: {err}"))?
        }
    };
    let repo_root = git_stdout(&start, ["rev-parse", "--show-toplevel"])?;
    let repo_root = PathBuf::from(repo_root.trim_end());
    let attributes_path = git_stdout(&repo_root, ["rev-parse", "--git-path", "info/attributes"])?;
    let attributes_path = repo_relative_git_path(&repo_root, attributes_path.trim_end());
    Ok((repo_root, attributes_path))
}

fn repo_relative_git_path(repo_root: &Path, path: &str) -> PathBuf {
    let path = PathBuf::from(path);
    if path.is_absolute() {
        path
    } else {
        repo_root.join(path)
    }
}

fn shell_quote_path(path: &Path) -> Result<String, String> {
    let Some(value) = path.to_str() else {
        return Err(format!("{}: path is not valid UTF-8", path.display()));
    };
    Ok(shell_quote(value))
}

fn shell_quote(value: &str) -> String {
    if value
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '/' | '.' | '_' | '-' | '+'))
    {
        return value.to_owned();
    }
    format!("'{}'", value.replace('\'', "'\\''"))
}
