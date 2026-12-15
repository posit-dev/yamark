<!-- Draft notes for the next release here as user-facing changes land. See RELEASE.md. -->

`--wrap sentence` and `--wrap sentence:<n>` now use compact Markdown pipe tables. Editing a cell no longer changes the padding in other rows, keeping Git diffs small. `--table-widths preserve` still keeps the original widths.

Use `yamark format -g '*.md' .` to format only `.md` files. Repeat `-g` or `--glob` to combine patterns, as in `yamark format -g '*.{md,qmd}' -g '!template/' .`. The same filters work with `--check` and `--diff`.

To format the current directory in place, use `yamark format .`. Running `yamark format` by itself now shows help. In-place writes require a path, even when the directory contains a `yamark.toml`. To check or preview changes, use `yamark format --check .` or `yamark format --diff .`. Both still default to the current directory when the path is omitted.

Directory walks now include hidden paths such as `.agents/skills` and `.github/workflows`. Yamark still respects ignore files and skips common dependency directories, Quarto output and pkgdown sites by default.

Set `include` and `exclude` under `[format]` in `yamark.toml` to select files for directory walks, explicit paths and editor formatting. For example, `include = ["**/*", "_site/README.md"]` adds one file to the default selection. `exclude` always wins. Excluded stdin passes through unchanged.

The experimental `yamark git-filter` commands and the VS Code filtered diff have been removed. If you enabled the filter, [remove the driver and attributes](https://posit-dev.github.io/yamark/git-filter.html) in each clone before upgrading.

Yamark now provides a [pre-commit hook](https://posit-dev.github.io/yamark/usage.html#pre-commit) named `yamark-format`. It formats staged files when you commit. If a file changes, the commit stops so you can review and stage the edits.

`[paths]` overrides now match a `--stdin-file-path` that does not exist on disk on Windows, or when the path passes through a symlinked directory. Previously these paths could fail to match the config directory.

Yamark now preserves quotes around YAML 1.1 boolean spellings such as `"yes"`, `"no"`, `"on"`, and `"off"`. This prevents Helm and kubectl from interpreting those strings as booleans.

Yamark leaves a YAML file unchanged when any line starts with a configured template opener such as `{{` after optional whitespace. This preserves indentation that can affect the rendered YAML.
