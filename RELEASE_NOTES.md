<!-- Draft notes for the next release here as user-facing changes land. See RELEASE.md. -->

To format the current directory in place, use `yamark format .`. Running `yamark format` by itself now shows help. In-place writes require a path, even when the directory contains a `yamark.toml`. To check or preview changes, use `yamark format --check .` or `yamark format --diff .`. Both still default to the current directory when the path is omitted.

Use `exclude` in the `[format]` table of `yamark.toml` to keep files out of Yamark formatting. Its gitignore-style patterns are relative to the config directory. Unlike `.gitignore` and `.ignore`, which affect only directory traversal, `exclude` also applies to explicit paths and `--stdin-file-path`. Excluded file paths are counted as skipped, and stdin for an excluded path passes through unchanged. This also applies to editor Format Document and format-on-save; a configured next formatter still runs.

The experimental `yamark git-filter` commands and the VS Code filtered diff have been removed. If you enabled the filter, [remove the driver and attributes](https://posit-dev.github.io/yamark/git-filter.html) in each clone before upgrading.

Yamark now provides a [pre-commit hook](https://posit-dev.github.io/yamark/usage.html#pre-commit) named `yamark-format`. It formats staged files when you commit. If a file changes, the commit stops so you can review and stage the edits.

`[paths]` overrides now match a `--stdin-file-path` that does not exist on disk on Windows, or when the path passes through a symlinked directory. Previously these paths could fail to match the config directory.

Yamark now preserves quotes around YAML 1.1 boolean spellings such as `"yes"`, `"no"`, `"on"`, and `"off"`. This prevents Helm and kubectl from interpreting those strings as booleans.

Yamark now leaves YAML unchanged when a template expression starts a line outside a quoted string or block scalar. This prevents indentation changes that can break the rendered YAML. Inline expressions still allow surrounding YAML to format.
