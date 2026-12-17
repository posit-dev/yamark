//! File discovery, selection, and worker scheduling.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

use ignore::WalkBuilder;
use ignore::overrides::Override;

use super::diff::simple_diff;
use super::{
    FileChange, FileFormatResult, FormatExecutionOptions, FormatMode, IndexedOutcome,
    format_source_with_config,
};
use crate::config::{
    Config, SelectionCache, build_globs, should_descend, written_absolute_path, written_path_below,
};
use crate::core::document::{FileKind, FormatOptions};
use crate::diagnostic::{Diagnostic, Result, YamarkError};

/// Command-line globs narrow the files selected by the walker. Installing
/// overrides on WalkBuilder itself would also revive ignored files.
#[derive(Clone)]
pub(crate) struct GlobFilter(Override);

impl Default for GlobFilter {
    fn default() -> Self {
        Self(Override::empty())
    }
}

impl GlobFilter {
    pub(crate) fn new(patterns: &[String]) -> std::result::Result<Self, ignore::Error> {
        if patterns.is_empty() {
            return Ok(Self::default());
        }
        let root = std::env::current_dir().map_err(ignore::Error::Io)?;
        build_globs(&root, patterns.iter().map(String::as_str)).map(Self)
    }

    pub(crate) fn matches(&self, path: &Path) -> bool {
        if self.0.is_empty() {
            return true;
        }
        let path = self.relative_path(&written_absolute_path(path));
        !self.0.matched(&path, false).is_ignore()
            && path
                .parent()
                .is_none_or(|parent| self.allows_directory(parent))
    }

    // The matcher strips its root for descendants only. Spell sibling paths
    // relative to the same root so that e.g. !../docs/ also works there.
    fn relative_path(&self, absolute: &Path) -> PathBuf {
        let mut relative = PathBuf::new();
        for base in self.0.path().ancestors() {
            if let Some(rest) = written_path_below(absolute, base) {
                relative.push(rest);
                return relative;
            }
            relative.push("..");
        }
        // Paths on different Windows drives have no common ancestor.
        absolute.to_path_buf()
    }

    // Match only named directories. A walk starting above the working
    // directory can encounter both .. and the empty relative path.
    fn allows_directory(&self, relative: &Path) -> bool {
        relative
            .ancestors()
            .take_while(|dir| dir.file_name().is_some())
            .all(|dir| !self.0.matched(dir, true).is_ignore())
    }
}

#[derive(Debug, Clone)]
struct FormatCandidate {
    path: PathBuf,
    kind: FileKind,
    config: Option<Config>,
    excluded: bool,
}

impl FormatCandidate {
    fn new(
        path: &Path,
        absolute: &Path,
        globs: &GlobFilter,
        explicit: Option<&Config>,
        cache: &mut SelectionCache,
    ) -> Result<Self> {
        let kind = FileKind::for_path(path);
        let mut excluded = !globs.matches(absolute);
        let config = if kind.is_supported() && !excluded {
            let config = cache.select(absolute, explicit)?;
            excluded = config.is_none();
            config.map(|config| config.for_formatted_path(path))
        } else {
            None
        };
        Ok(Self {
            path: path.to_owned(),
            kind,
            config,
            excluded,
        })
    }
}

#[derive(Debug)]
struct FormatJob {
    index: usize,
    candidate: FormatCandidate,
}

fn format_worker_count() -> usize {
    std::thread::available_parallelism().map_or(1, |count| count.get())
}

fn format_worker_count_for_roots(paths: &[PathBuf]) -> usize {
    let max_workers = format_worker_count();
    if paths.is_empty() || !paths.iter().all(|path| path_is_file_like(path)) {
        return max_workers;
    }
    max_workers.min(paths.len()).max(1)
}

fn path_is_file_like(path: &Path) -> bool {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return true;
    };
    let file_type = metadata.file_type();
    if file_type.is_file() {
        return true;
    }
    if file_type.is_symlink() {
        return fs::metadata(path).is_ok_and(|target| target.is_file());
    }
    false
}

pub(super) fn format_single_explicit_file(
    paths: &[PathBuf],
    options: FormatOptions,
    mode: FormatMode,
    config: Option<&Config>,
    execution: FormatExecutionOptions,
    globs: &GlobFilter,
) -> Option<Result<IndexedOutcome>> {
    let [path] = paths else {
        return None;
    };
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(_) => {
            return Some(Err(YamarkError::from(
                Diagnostic::error("path does not exist").with_path(path),
            )));
        }
    };
    let file_type = metadata.file_type();
    let is_file = if file_type.is_symlink() {
        match fs::metadata(path) {
            Ok(target) if target.is_file() => true,
            Ok(target) if target.is_dir() => return None,
            Ok(_) => false,
            Err(_) => {
                return Some(Err(YamarkError::from(
                    Diagnostic::error("path does not exist").with_path(path),
                )));
            }
        }
    } else if file_type.is_file() {
        true
    } else if file_type.is_dir() {
        return None;
    } else {
        false
    };
    if !is_file {
        return Some(Err(YamarkError::from(
            Diagnostic::error("path is not a file or directory").with_path(path),
        )));
    }

    let candidate = FormatCandidate::new(
        path,
        &written_absolute_path(path),
        globs,
        config,
        &mut SelectionCache::default(),
    );
    Some(candidate.map(|candidate| format_candidate(0, &candidate, options, mode, execution)))
}

pub(super) fn format_streaming_candidates(
    paths: Vec<PathBuf>,
    options: FormatOptions,
    mode: FormatMode,
    config: Option<Config>,
    execution: FormatExecutionOptions,
    globs: &GlobFilter,
) -> Result<(Vec<IndexedOutcome>, usize)> {
    let worker_count = format_worker_count_for_roots(&paths);
    let queue_capacity = worker_count.saturating_mul(2).max(1);
    let (job_sender, job_receiver) = mpsc::sync_channel::<FormatJob>(queue_capacity);
    let (outcome_sender, outcome_receiver) = mpsc::channel::<IndexedOutcome>();
    let job_receiver = Arc::new(Mutex::new(job_receiver));

    let mut stream_result = Ok(0usize);
    thread::scope(|scope| {
        for _ in 0..worker_count {
            let job_receiver = Arc::clone(&job_receiver);
            let outcome_sender = outcome_sender.clone();
            scope.spawn(move || {
                loop {
                    let job = {
                        let receiver = job_receiver
                            .lock()
                            .expect("formatter work queue lock was poisoned");
                        receiver.recv()
                    };
                    let Ok(job) = job else {
                        break;
                    };
                    let outcome =
                        format_candidate(job.index, &job.candidate, options, mode, execution);
                    if outcome_sender.send(outcome).is_err() {
                        break;
                    }
                }
            });
        }
        drop(outcome_sender);

        let mut producer = CandidateProducer::new(config, job_sender, globs);
        stream_result = producer.stream(paths).map(|()| producer.scanned());
    });

    let scanned = stream_result?;
    Ok((outcome_receiver.into_iter().collect(), scanned))
}

struct CandidateProducer<'a> {
    explicit_config: Option<Config>,
    globs: &'a GlobFilter,
    selection: SelectionCache,
    seen: BTreeSet<(bool, PathBuf)>,
    sender: mpsc::SyncSender<FormatJob>,
    next_index: usize,
}

impl<'a> CandidateProducer<'a> {
    fn new(
        explicit_config: Option<Config>,
        sender: mpsc::SyncSender<FormatJob>,
        globs: &'a GlobFilter,
    ) -> Self {
        Self {
            explicit_config,
            globs,
            selection: SelectionCache::default(),
            seen: BTreeSet::new(),
            sender,
            next_index: 0,
        }
    }

    fn stream(&mut self, paths: Vec<PathBuf>) -> Result<()> {
        let roots = if paths.is_empty() {
            vec![PathBuf::from(".")]
        } else {
            paths
        };
        for root in roots {
            self.stream_root(root)?;
        }
        Ok(())
    }

    fn stream_root(&mut self, root: PathBuf) -> Result<()> {
        let metadata = fs::symlink_metadata(&root).map_err(|_| {
            YamarkError::from(Diagnostic::error("path does not exist").with_path(&root))
        })?;
        let file_type = metadata.file_type();
        if file_type.is_symlink() {
            let target = fs::metadata(&root).map_err(|_| {
                YamarkError::from(Diagnostic::error("path does not exist").with_path(&root))
            })?;
            if target.is_file() {
                self.push_candidate(&root, &written_absolute_path(&root))?;
            } else if target.is_dir() {
                self.stream_directory(&root)?;
            }
        } else if file_type.is_file() {
            self.push_candidate(&root, &written_absolute_path(&root))?;
        } else if file_type.is_dir() {
            self.stream_directory(&root)?;
        } else {
            return Err(YamarkError::from(
                Diagnostic::error("path is not a file or directory").with_path(&root),
            ));
        }
        Ok(())
    }

    fn stream_directory(&mut self, root: &Path) -> Result<()> {
        let absolute = written_absolute_path(root);
        if !self.globs.0.is_empty()
            && !self
                .globs
                .allows_directory(&self.globs.relative_path(&absolute))
        {
            return Ok(());
        }
        // WalkBuilder doesn't call filter_entry for the root.
        for dir in absolute.ancestors() {
            if !should_descend(dir, self.explicit_config.as_ref()) {
                return Ok(());
            }
        }
        let mut builder = WalkBuilder::new(root);
        builder.follow_links(false).hidden(false);
        let globs = self.globs.clone();
        let explicit = self.explicit_config.clone();
        builder.filter_entry(move |entry| {
            if !entry.file_type().is_some_and(|ty| ty.is_dir()) {
                return true;
            }
            if !globs.0.is_empty() {
                let relative = globs.relative_path(&written_absolute_path(entry.path()));
                if !globs.allows_directory(&relative) {
                    return false;
                }
            }
            should_descend(entry.path(), explicit.as_ref())
        });
        builder.sort_by_file_name(|left, right| left.cmp(right));
        for entry in builder.build() {
            let entry = entry
                .map_err(|err| YamarkError::new(format!("failed to walk directory: {err}")))?;
            if entry.file_type().is_some_and(|ty| ty.is_file()) {
                // Only the supplied root can contain `..`. Resolve it once,
                // keeping the original spelling for diagnostics and writes.
                let relative = entry
                    .path()
                    .strip_prefix(root)
                    .expect("a file under the walk root");
                self.push_candidate(entry.path(), &absolute.join(relative))?;
            }
        }
        Ok(())
    }

    fn push_candidate(&mut self, path: &Path, absolute: &Path) -> Result<()> {
        let candidate = FormatCandidate::new(
            path,
            absolute,
            self.globs,
            self.explicit_config.as_ref(),
            &mut self.selection,
        )?;
        // An exclusion matches a symlink by its own name, so an excluded
        // symlink must not hide its target from the same run.
        let canonical = fs::canonicalize(absolute).unwrap_or_else(|_| path.to_owned());
        if !self.seen.insert((candidate.excluded, canonical)) {
            return Ok(());
        }
        let index = self.next_index;
        self.next_index += 1;
        self.sender
            .send(FormatJob { index, candidate })
            .map_err(|_| YamarkError::new("formatter worker queue closed"))?;
        Ok(())
    }

    fn scanned(&self) -> usize {
        self.next_index
    }
}

fn format_candidate(
    index: usize,
    candidate: &FormatCandidate,
    options: FormatOptions,
    mode: FormatMode,
    execution: FormatExecutionOptions,
) -> IndexedOutcome {
    let path = candidate.path.clone();
    let result = if !candidate.kind.is_supported() || candidate.excluded {
        FileFormatResult::Skipped
    } else {
        match read_utf8_file(&candidate.path) {
            Ok(input) => {
                let diff_input = (mode == FormatMode::Diff).then(|| input.clone());
                let config = candidate
                    .config
                    .as_ref()
                    .expect("supported candidates have a resolved config");
                match format_source_with_config(&candidate.path, input, options, config, execution)
                {
                    Ok(formatted) if formatted.changed => FileFormatResult::Changed {
                        diagnostics: formatted.diagnostics,
                        change: match mode {
                            FormatMode::Check => FileChange::Check,
                            FormatMode::Write => FileChange::Write(formatted.output),
                            FormatMode::Diff => FileChange::Diff(simple_diff(
                                &candidate.path,
                                diff_input
                                    .as_deref()
                                    .expect("diff mode keeps original input"),
                                &formatted.output,
                            )),
                        },
                    },
                    Ok(formatted) => FileFormatResult::Unchanged {
                        diagnostics: formatted.diagnostics,
                    },
                    Err(err) => FileFormatResult::Failed(err.diagnostic),
                }
            }
            Err(err) => FileFormatResult::Failed(
                Diagnostic::error(format!("failed to read file: {err}")).with_path(&candidate.path),
            ),
        }
    };
    IndexedOutcome {
        index,
        path,
        result,
    }
}

fn read_utf8_file(path: &Path) -> std::io::Result<String> {
    let bytes = fs::read(path)?;
    if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "unsupported encoding: UTF-16 BOM",
        ));
    }
    String::from_utf8(bytes).map_err(|err| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("invalid UTF-8: {err}"),
        )
    })
}
