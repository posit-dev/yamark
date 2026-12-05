<!-- Draft notes for the next release here as user-facing changes land. See RELEASE.md. -->

To format the current directory in place, use `yamark format .`. Running `yamark format` by itself now shows help. In-place writes require a path, even when the directory contains a `yamark.toml`. To check or preview changes, use `yamark format --check .` or `yamark format --diff .`. Both still default to the current directory when the path is omitted.

Use `exclude` in the `[format]` table of `yamark.toml` to keep files out of Yamark formatting. Its gitignore-style patterns are relative to the config directory. Unlike `.gitignore` and `.ignore`, which affect only directory traversal, `exclude` also applies to explicit paths, `--stdin-file-path`, and Git clean and smudge filters. Excluded file paths are counted as skipped, and stdin for an excluded path passes through unchanged. This also applies to editor Format Document and format-on-save; a configured next formatter still runs.

The experimental Git filter now reads the tracked `yamark.toml` from the tree being checked out, so excluded files keep their original bytes in a fresh worktree. New filter installations configure this automatically. To update an existing installation with `yamark` on your path, run `git config filter.yamark-md.process "yamark git-filter process"` in the repository.

`yamark git-filter check` verifies committed Markdown against the attributes and configuration in the same commit, even if local files are missing or edited.

Git clean, smudge, and round-trip checks now skip external embedded formatters. Use `yamark format <path>` in a trusted checkout to format embedded code with your project's tools.

Git filter setup leaves `merge.renormalize` under your control. If an earlier Yamark installation enabled it, run `git config --local --unset merge.renormalize` in that clone. With Git's default merge settings, an incoming branch can exclude a file and preserve its formatting when both branches edited it.

`[paths]` overrides now match a `--stdin-file-path` that does not exist on disk on Windows, or when the path passes through a symlinked directory. Previously these paths could fail to match the config directory.
