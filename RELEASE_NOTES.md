<!-- Draft notes for the next release here as user-facing changes land. See RELEASE.md. -->

To format the current directory in place, use `yamark format .`. Running `yamark format` by itself now shows help. In-place writes require a path, even when the directory contains a `yamark.toml`. To check or preview changes, use `yamark format --check .` or `yamark format --diff .`. Both still default to the current directory when the path is omitted.

Use `exclude` in the `[format]` table of `yamark.toml` to keep files out of Yamark formatting. Its gitignore-style patterns are relative to the config directory. Unlike `.gitignore` and `.ignore`, which affect only directory traversal, `exclude` also applies to explicit paths and `--stdin-file-path`. Excluded file paths are counted as skipped, and stdin for an excluded path passes through unchanged. This also applies to editor Format Document and format-on-save; a configured next formatter still runs.

`[paths]` overrides now match a `--stdin-file-path` that does not exist on disk on Windows, or when the path passes through a symlinked directory. Previously these paths could fail to match the config directory.

The experimental Git filter now uses built-in formatting and document directives without reading `yamark.toml` or running external embedded formatters. Before upgrading, move any filter exclusions from `[format] exclude` to Git attributes such as `NEWS.md -filter`. Ordinary formatting still uses project configuration.

The experimental `adopt` and `join` commands have been removed. Configure the driver in each clone. To normalize tracked files, start with a clean worktree and index, run `git add --renormalize .`, and review the staged diff before committing. Setup and teardown leave `merge.renormalize` unchanged.

`yamark git-filter check` now checks regular Markdown paths, tracked attributes, and blobs from one captured `HEAD` tree, while preserving local and global Git attribute overrides. It leaves staged and working content unchanged and requires Git 2.40 or later.
