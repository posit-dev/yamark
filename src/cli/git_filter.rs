//! Git clean/smudge commands and repository adoption lifecycle.

mod attributes;
mod checkout;
mod driver;
mod process;
mod worktree;

use std::env;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command as ProcessCommand, ExitCode};

use clap::Subcommand;

use super::{parse_positive_usize, run_stdin};
use crate::config::{Config, discover_config_within};
use crate::core::document::{FormatOptions, MarkdownWrap};
use crate::workspace::{FormatExecutionOptions, format_source_with_config};
use attributes::{
    append_missing_attribute_lines, count_yamark_filter_attribute_lines,
    git_filter_attribute_patterns, line_has_yamark_filter_attribute,
    remove_yamark_filter_attribute_lines,
};
use process::{git_stdout, local_git_config_count, run_git_config, unset_git_config_key};

#[derive(Debug, Subcommand)]
pub(super) enum GitFilterCommand {
    Clean {
        #[arg(long, allow_hyphen_values = true)]
        stdin_filename: PathBuf,
    },
    Smudge {
        #[arg(long, allow_hyphen_values = true)]
        stdin_filename: PathBuf,
        #[arg(long, help = "Read configuration from this Git tree during checkout")]
        source_tree: Option<String>,
        #[arg(long, default_value_t = 72, value_parser = parse_positive_usize)]
        markdown_wrap_at_column: usize,
    },
    #[command(about = "Serve Git's process filter protocol for checkout-aware smudging")]
    Process,
    #[command(about = "Adopt the yamark Git filter for a shared repository")]
    Adopt {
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
    #[command(about = "Join a repository that has already adopted the yamark Git filter")]
    Join {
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
        GitFilterCommand::Clean { stdin_filename } => run_git_filter(
            stdin_filename,
            MarkdownWrap::Sentence,
            FilterSource::Worktree,
        ),
        GitFilterCommand::Smudge {
            stdin_filename,
            markdown_wrap_at_column,
            source_tree,
        } => {
            let source = match source_tree {
                Some(tree) => FilterSource::Tree(tree),
                None if env::var_os(driver::DELAYED_ENV).is_some() => FilterSource::Delayed,
                None => match env::var(driver::SOURCE_TREE_ENV) {
                    Ok(tree) => {
                        FilterSource::Checkout(tree, env::var(driver::SOURCE_BLOB_ENV).ok())
                    }
                    Err(_) => FilterSource::Worktree,
                },
            };
            run_git_filter(
                stdin_filename,
                MarkdownWrap::Column(markdown_wrap_at_column),
                source,
            )
        }
        GitFilterCommand::Process => driver::run(),
        GitFilterCommand::Adopt {
            repo,
            yamark,
            markdown_wrap_at_column,
            paths,
        } => run_git_filter_adopt(repo, yamark, markdown_wrap_at_column, paths),
        GitFilterCommand::Join {
            repo,
            yamark,
            markdown_wrap_at_column,
        } => run_git_filter_join(repo, yamark, markdown_wrap_at_column),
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

fn filter_options(wrap: MarkdownWrap) -> FormatOptions {
    FormatOptions {
        markdown_wrap: wrap,
        markdown_compact_tables: true,
        respect_frontmatter_markdown_options: false,
        // Git can supply configuration from a revision before checkout.
        // Keep both directions and round-trip checks independent of executables.
        skip_embedded_formatters: true,
        ..FormatOptions::default()
    }
}

enum FilterSource {
    Worktree,
    Delayed,
    Tree(String),
    Checkout(String, Option<String>),
}

fn run_git_filter(path: PathBuf, wrap: MarkdownWrap, source: FilterSource) -> ExitCode {
    if crate::core::document::FileKind::for_path(&path) != crate::core::document::FileKind::Markdown
    {
        eprintln!("{}:1:1: error: unsupported Git filter path", path.display());
        return ExitCode::from(1);
    }
    run_stdin(
        path,
        |path| {
            let path = &checkout::lookup_path(path);
            let mut configs = checkout::CheckoutConfigs::default();
            match source {
                FilterSource::Delayed => Ok(configs.for_delayed(Path::new("."), path)),
                FilterSource::Tree(tree) => configs
                    .for_path(Path::new("."), &tree, path)
                    .map(|file| file.and_then(checkout::CheckoutPath::included)),
                FilterSource::Checkout(tree, blob) => configs.for_smudge(
                    Path::new("."),
                    &tree,
                    path,
                    blob.as_deref().map(str::as_bytes),
                ),
                FilterSource::Worktree => direct_worktree_config(path),
            }
        },
        filter_options(wrap),
        FormatExecutionOptions {
            markdown_wrap_override: Some(wrap),
            ..FormatExecutionOptions::default()
        },
    )
}

fn direct_worktree_config(path: &Path) -> crate::diagnostic::Result<Option<Config>> {
    if env::var_os("GIT_DIR").is_some() || env::var_os("GIT_WORK_TREE").is_some() {
        // Git supplies a worktree-relative %f. Resolve its environment from
        // the directory in which it launched the filter.
        let root =
            process::worktree_root(Path::new(".")).map_err(crate::diagnostic::YamarkError::new)?;
        return match root {
            Some(root) => worktree_config(&root.join(path), Some(&root)),
            None => Ok(Some(Config::default())),
        };
    }

    let absolute = std::path::absolute(path)
        .map_err(|err| crate::diagnostic::YamarkError::new(err.to_string()))?;
    let path = crate::config::resolve_parent_components(&absolute);
    // A virtual file may exist only on stdin. A directory link may enter a
    // different checkout. Keep the written owner's boundary while respecting
    // nested repositories that are still inside it.
    let probe = |dir: &Path| process::worktree_root(dir).ok().flatten();
    let mut root = path
        .ancestors()
        .skip(1)
        .find(|dir| dir.is_dir())
        .and_then(probe);
    for dir in path.ancestors().skip(1) {
        if root.as_ref().is_some_and(|root| path.starts_with(root)) {
            break;
        }
        if dir.is_symlink()
            && let Some(owner) = dir.parent().and_then(probe)
            && root
                .as_ref()
                .is_none_or(|target| !target.starts_with(&owner))
        {
            root = Some(owner);
        }
    }
    worktree_config(&path, root.as_deref())
}

fn worktree_config(path: &Path, root: Option<&Path>) -> crate::diagnostic::Result<Option<Config>> {
    let Some(candidate) = discover_config_within(path, root) else {
        return Ok(Some(Config::default()));
    };
    worktree_file_config(path, &candidate)
}

fn worktree_file_config(
    path: &Path,
    candidate: &Path,
) -> crate::diagnostic::Result<Option<Config>> {
    if let Some(misnamed) = misnamed_git_config(candidate)
        .map_err(|err| crate::diagnostic::YamarkError::new(err.to_string()).with_path(candidate))?
    {
        return Err(crate::diagnostic::YamarkError::new(
            "rename the Git filter configuration file to exactly yamark.toml",
        )
        .with_path(misnamed));
    }
    let config = Config::from_path(candidate)?;
    Ok((!config.excludes(path)).then(|| config.for_formatted_path(path)))
}

fn misnamed_git_config(candidate: &Path) -> io::Result<Option<PathBuf>> {
    // Discovery found the lowercase path. A case-sensitive directory rejects
    // the uppercase probe. Some filesystems resolve it to the stored spelling.
    match candidate.with_file_name("YAMARK.TOML").canonicalize() {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Ok(path)
            if path.file_name() == candidate.file_name()
                && !candidate.symlink_metadata()?.is_symlink() =>
        {
            return Ok(None);
        }
        _ => {}
    }
    // A config symlink takes its own name. If canonicalization cannot tell
    // us that name, read the actual directory entry.
    let directory = candidate.parent().expect("config has a parent");
    let mut misnamed = directory.to_owned();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == "yamark.toml" {
            return Ok(None);
        }
        if name.eq_ignore_ascii_case("yamark.toml") {
            misnamed = entry.path();
        }
    }
    Ok(Some(misnamed))
}

fn run_git_filter_adopt(
    repo: Option<PathBuf>,
    yamark: Option<PathBuf>,
    width: usize,
    paths: Vec<PathBuf>,
) -> ExitCode {
    match adopt_git_filter(repo, yamark, width, paths) {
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

fn run_git_filter_join(repo: Option<PathBuf>, yamark: Option<PathBuf>, width: usize) -> ExitCode {
    match join_git_filter(repo, yamark, width) {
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
        "Configured yamark Git filter in {}\nUpdated {} with {added} new attribute pattern(s)\n\nNext step:\n  git add --renormalize .\n\nUndo:\n  Temporarily stage one file exactly as it appears in the working tree:\n    git -c filter.yamark-md.clean=cat add <path>\n  Permanently remove this local setup:\n    yamark git-filter teardown\n\nPer-file control:\n  Add later Git attribute lines to .git/info/attributes or .gitattributes:\n    NEWS.md -filter\n  Then use the normal formatter for that file, for example:\n    yamark format --wrap {width} NEWS.md\n  Use <!-- fmt: skip file --> inside a Markdown file to leave its contents untouched.",
        repo_root.display(),
        attributes_path.display(),
    ))
}

fn adopt_git_filter(
    repo: Option<PathBuf>,
    yamark: Option<PathBuf>,
    width: usize,
    paths: Vec<PathBuf>,
) -> Result<String, String> {
    let (repo_root, info_attributes_path) = git_filter_repo_paths(repo)?;
    let mut staging = worktree::AdoptionStaging::begin(&repo_root)?;
    ensure_clean_worktree(&repo_root)?;
    ensure_no_local_yamark_filter_setup(&repo_root, &info_attributes_path)?;

    let attributes_path = repo_root.join(".gitattributes");
    let previous_attributes = read_optional_file(&attributes_path)?;
    match adopt_git_filter_inner(
        &repo_root,
        yamark,
        width,
        paths,
        &attributes_path,
        &mut staging,
    ) {
        Ok(summary) => Ok(summary),
        Err(err @ worktree::InstallError::IndexBusy(_)) => Err(format!(
            "{err}\nAdoption remains staged. Review the index and working tree before continuing."
        )),
        Err(err) => {
            match rollback_adopt(&repo_root, &attributes_path, previous_attributes, &staging) {
                Ok(()) if matches!(err, worktree::InstallError::IncompleteRollback(_)) => Err(
                    format!("{err}\nRollback incomplete. Review the repository before continuing."),
                ),
                Ok(()) => Err(format!("{err}\nRolled back yamark Git filter adoption.")),
                Err(rollback_err) => Err(format!(
                    "{err}\nRollback failed: {rollback_err}\nReview the repository before continuing."
                )),
            }
        }
    }
}

fn adopt_git_filter_inner(
    repo_root: &Path,
    yamark: Option<PathBuf>,
    width: usize,
    paths: Vec<PathBuf>,
    attributes_path: &Path,
    staging: &mut worktree::AdoptionStaging,
) -> Result<String, worktree::InstallError> {
    configure_git_filter(repo_root, yamark, width)?;
    let patterns = git_filter_attribute_patterns(repo_root, paths)?;
    let added = append_missing_attribute_lines(attributes_path, &patterns)?;
    let targets = tracked_yamark_filter_paths(repo_root, BlobSource::Index)?;
    if targets.is_empty() {
        return Err("no tracked Markdown files match filter=yamark-md"
            .to_owned()
            .into());
    }

    let staged = staging.stage(repo_root, &targets)?;
    verify_roundtrip(repo_root, &targets, BlobSource::Index, width)?;
    worktree::Checkout::Adopt.install(repo_root, &targets, staged)?;

    Ok(format!(
        "Adopted yamark Git filter in {}\nUpdated .gitattributes with {added} new attribute pattern(s)\nStaged .gitattributes and {} normalized Markdown file(s).\n\nReview and commit with:\n  git diff --cached\n  git commit -m \"Normalize Markdown with yamark Git filter\"",
        repo_root.display(),
        targets.len(),
    ))
}

fn join_git_filter(
    repo: Option<PathBuf>,
    yamark: Option<PathBuf>,
    width: usize,
) -> Result<String, String> {
    let (repo_root, _) = git_filter_repo_paths(repo)?;
    let snapshot = worktree::IndexSnapshot::read(&repo_root).map_err(|err| err.to_string())?;
    ensure_clean_worktree(&repo_root)?;
    ensure_not_behind_upstream(&repo_root)?;
    let tree = shared_filter_tree(&repo_root)?;
    configure_git_filter(&repo_root, yamark, width)?;

    let targets = tracked_yamark_filter_paths(&repo_root, BlobSource::Index)?;
    if targets.is_empty() {
        return Err("no tracked Markdown files match filter=yamark-md".to_owned());
    }
    verify_roundtrip(&repo_root, &targets, BlobSource::Tree(&tree), width)?;
    worktree::Checkout::Join
        .install(
            &repo_root,
            &targets,
            snapshot.ok_or("Git index is missing")?,
        )
        .map_err(|err| err.to_string())?;
    // The temporary checkout may itself have lived inside the working tree.
    ensure_clean_worktree(&repo_root)?;

    Ok(format!(
        "Joined yamark Git filter in {}\nConfigured local filter driver and checked {} committed Markdown file(s).",
        repo_root.display(),
        targets.len(),
    ))
}

fn check_git_filter(repo: Option<PathBuf>, width: usize) -> Result<String, String> {
    let (repo_root, _) = git_filter_repo_paths(repo)?;
    let tree = shared_filter_tree(&repo_root)?;
    let source = BlobSource::Tree(&tree);
    let targets = tracked_yamark_filter_paths(&repo_root, source)?;
    if targets.is_empty() {
        return Err("no tracked Markdown files match filter=yamark-md".to_owned());
    }
    verify_roundtrip(&repo_root, &targets, source, width)?;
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

#[derive(Clone, Copy)]
enum BlobSource<'a> {
    Tree(&'a str),
    Index,
}

impl<'a> BlobSource<'a> {
    fn tree(self) -> &'a str {
        match self {
            Self::Tree(tree) => tree,
            Self::Index => "",
        }
    }

    fn spec(self, path: &Path) -> OsString {
        let mut spec = OsString::from(self.tree());
        spec.push(":");
        spec.push(path);
        spec
    }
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
        &default_clean_command(&yamark),
    )?;
    run_git_config(
        repo_root,
        "filter.yamark-md.smudge",
        &format!("{}{width}", default_smudge_prefix(&yamark)),
    )?;
    run_git_config(repo_root, "filter.yamark-md.required", "true")?;
    run_git_config(
        repo_root,
        "filter.yamark-md.process",
        &format!("{yamark} git-filter process"),
    )
}

fn default_clean_command(yamark: &str) -> String {
    format!("{yamark} git-filter clean --stdin-filename %f")
}

fn default_smudge_prefix(yamark: &str) -> String {
    format!("{yamark} git-filter smudge --stdin-filename %f --markdown-wrap-at-column ")
}

fn ensure_clean_worktree(repo_root: &Path) -> Result<(), String> {
    let status = git_stdout(repo_root, ["--no-optional-locks", "status", "--porcelain"])?;
    if status.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "working tree is not clean; commit or stash changes first\n{status}"
        ))
    }
}

fn ensure_no_unstaged_changes(repo_root: &Path) -> Result<(), String> {
    let diff = git_stdout(repo_root, ["--no-optional-locks", "diff", "--name-only"])?;
    if diff.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "checkout form is not clean after smudge\nunstaged files:\n{diff}"
        ))
    }
}

fn ensure_no_local_yamark_filter_setup(
    repo_root: &Path,
    info_attributes_path: &Path,
) -> Result<(), String> {
    for key in [
        "filter.yamark-md.clean",
        "filter.yamark-md.smudge",
        "filter.yamark-md.process",
        "filter.yamark-md.required",
    ] {
        if local_git_config_count(repo_root, key)? > 0 {
            return Err(format!(
                "existing local Git filter config {key} is set; run yamark git-filter teardown first"
            ));
        }
    }
    let local_attribute_lines = count_yamark_filter_attribute_lines(info_attributes_path)?;
    if local_attribute_lines > 0 {
        return Err(format!(
            "{} already contains yamark filter attributes; run yamark git-filter teardown first",
            info_attributes_path.display()
        ));
    }
    Ok(())
}

fn ensure_not_behind_upstream(repo_root: &Path) -> Result<(), String> {
    let upstream = ProcessCommand::new("git")
        .arg("-C")
        .arg(repo_root)
        .arg("rev-parse")
        .arg("--abbrev-ref")
        .arg("--symbolic-full-name")
        .arg("@{upstream}")
        .output()
        .map_err(|err| format!("failed to run git rev-parse: {err}"))?;
    if !upstream.status.success() {
        return Ok(());
    }

    let behind = git_stdout(repo_root, ["rev-list", "--count", "HEAD..@{upstream}"])?;
    let behind = behind
        .trim()
        .parse::<usize>()
        .map_err(|err| format!("git rev-list output was not a count: {err}"))?;
    if behind > 0 {
        return Err("branch is behind upstream. Run git pull --ff-only first, then run yamark git-filter join.".to_owned());
    }
    Ok(())
}

fn shared_filter_tree(repo_root: &Path) -> Result<String, String> {
    let tree = git_stdout(repo_root, ["rev-parse", "--verify", "HEAD^{tree}"])?;
    let tree = tree.trim_end();
    let attributes = git_stdout(
        repo_root,
        ["cat-file", "blob", &format!("{tree}:.gitattributes")],
    )?;
    if attributes.lines().any(line_has_yamark_filter_attribute) {
        Ok(tree.to_owned())
    } else {
        Err("HEAD:.gitattributes does not contain filter=yamark-md; run yamark git-filter adopt in the maintainer checkout first".to_owned())
    }
}

fn tracked_yamark_filter_paths(
    repo_root: &Path,
    source: BlobSource<'_>,
) -> Result<Vec<PathBuf>, String> {
    // NUL records contain native filename bytes, not UTF-8 text or Git's
    // presentation quoting. Each check-attr response is path, name, then value.
    let mut attr = process::git_query(repo_root);
    attr.arg("check-attr");
    let legacy_index;
    let tracked = match source {
        BlobSource::Tree(tree) => {
            if process::supports_tree_attributes(repo_root)? {
                attr.arg(format!("--source={tree}"));
            } else {
                legacy_index = process::TreeIndex::read_tree(repo_root, tree)?;
                attr = legacy_index.git(repo_root);
                attr.args(["check-attr", "--cached"]);
            }
            process::git_stdout_bytes(repo_root, ["ls-tree", "-rz", "--full-tree", tree])?
        }
        BlobSource::Index => process::git_stdout_bytes(repo_root, ["ls-files", "--stage", "-z"])?,
    };
    let mut names = Vec::new();
    for entry in tracked
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
    {
        let (name, [mode, _, stage_or_oid]) = process::entry_fields(entry)?;
        if !matches!(mode, b"100644" | b"100755")
            || (matches!(source, BlobSource::Index) && stage_or_oid != b"0")
        {
            continue;
        }
        let path = Path::new(
            driver::native_path(name).map_err(|err| format!("git path was not UTF-8: {err}"))?,
        );
        if crate::core::document::FileKind::for_path(path)
            == crate::core::document::FileKind::Markdown
        {
            names.extend_from_slice(name);
            names.push(0);
        }
    }
    attr.args(["-z", "--stdin", "filter"])
        .stderr(std::process::Stdio::piped());
    let output = process::checked_stdout(driver::run_with_input(&mut attr, &names))?;
    let mut fields = output.split(|&byte| byte == 0);
    let mut paths = Vec::new();
    while let Some(name) = fields.next().filter(|name| !name.is_empty()) {
        let (Some(b"filter"), Some(value)) = (fields.next(), fields.next()) else {
            return Err("invalid git check-attr record".to_owned());
        };
        if value == b"yamark-md" {
            paths.push(PathBuf::from(
                driver::native_path(name).map_err(|err| err.to_string())?,
            ));
        }
    }
    Ok(paths)
}

fn verify_roundtrip(
    repo_root: &Path,
    paths: &[PathBuf],
    source: BlobSource<'_>,
    width: usize,
) -> Result<(), String> {
    let mut failures = Vec::new();
    let mut configs = checkout::CheckoutConfigs::default();
    for path in paths {
        let source_path = repo_root.join(path);
        let Some(file) = configs
            .for_path(repo_root, source.tree(), path)
            .map_err(|err| err.diagnostic.render())?
        else {
            return Err(format!(
                "{}: cannot verify a blob with conflicted settings",
                path.display()
            ));
        };
        let Some(config) = file.included() else {
            continue;
        };
        let blob = git_blob(repo_root, source, path)?;
        let smudged = format_git_filter_text(
            &source_path,
            blob.clone(),
            MarkdownWrap::Column(width),
            &config,
        )?;
        let cleaned =
            format_git_filter_text(&source_path, smudged, MarkdownWrap::Sentence, &config)?;
        if cleaned != blob {
            failures.push(format!(
                "{}: roundtrip failure: clean(smudge(blob)) != blob",
                path.display()
            ));
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("\n"))
    }
}

fn git_blob(repo_root: &Path, source: BlobSource<'_>, path: &Path) -> Result<String, String> {
    git_stdout(repo_root, [OsString::from("show"), source.spec(path)])
}

fn format_git_filter_text(
    path: &Path,
    input: String,
    wrap: MarkdownWrap,
    config: &Config,
) -> Result<String, String> {
    format_source_with_config(
        path,
        input,
        filter_options(wrap),
        config,
        FormatExecutionOptions {
            markdown_wrap_override: Some(wrap),
            ..FormatExecutionOptions::default()
        },
    )
    .map(|formatted| formatted.output)
    .map_err(|err| err.diagnostic.render())
}

fn read_optional_file(path: &Path) -> Result<Option<String>, String> {
    match fs::read_to_string(path) {
        Ok(contents) => Ok(Some(contents)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("{}: failed to read file: {err}", path.display())),
    }
}

fn restore_optional_file(path: &Path, contents: Option<String>) -> Result<(), String> {
    match contents {
        Some(contents) => fs::write(path, contents)
            .map_err(|err| format!("{}: failed to restore file: {err}", path.display())),
        None => match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(format!("{}: failed to remove file: {err}", path.display())),
        },
    }
}

fn rollback_adopt(
    repo_root: &Path,
    attributes_path: &Path,
    previous_attributes: Option<String>,
    staging: &worktree::AdoptionStaging,
) -> Result<(), String> {
    let mut errors = Vec::new();
    if let Err(err) = staging.rollback(repo_root) {
        errors.push(err.to_string());
    }
    if let Err(err) = restore_optional_file(attributes_path, previous_attributes) {
        errors.push(err);
    }
    if let Err(err) = unset_git_filter_config(repo_root) {
        errors.push(err);
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

fn unset_git_filter_config(repo_root: &Path) -> Result<usize, String> {
    [
        "filter.yamark-md.clean",
        "filter.yamark-md.smudge",
        "filter.yamark-md.process",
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
