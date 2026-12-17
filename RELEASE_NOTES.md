<!-- Draft notes for the next release here as user-facing changes land. See RELEASE.md. -->

Yamark 0.7.0 adds file selection with globs, a pre-commit hook, and YAML formatting for Quarto chunk options.

## Command line

### Before you upgrade

- **Pass a path to write files.** Use `yamark format .` for the current directory. Bare `yamark format` now shows help, even with a `yamark.toml`. Both `--check` and `--diff` still default to the current directory.
- **Preview hidden files.** Directory walks now include paths such as `.github/workflows`. Run `yamark format --diff .` to see what would change. Yamark respects ignore files and skips common dependency directories, Quarto output and pkgdown sites by default.
- **Retire the experimental Git filter.** If you enabled it, [remove the driver and attributes](https://posit-dev.github.io/yamark/git-filter.html) in each clone before upgrading. Yamark no longer provides the `git-filter` commands.

### Choosing files

- Use `yamark format -g '*.{md,qmd}' -g '!template/' .` to format Markdown and Quarto files outside directories named `template`. The same globs work with `--check` and `--diff`.
- Set [`include` and `exclude`](https://posit-dev.github.io/yamark/reference-config.html#excluded-files) under `[format]` in `yamark.toml` to share ripgrep globs across the CLI and editors. Exclusions take precedence, even for explicit paths. Excluded stdin passes through unchanged.
- A symlinked `yamark.toml` uses the directory containing the link as the project root. `[paths]` overrides now match new files on Windows and through symlinked directories.
- The [`yamark-format` pre-commit hook](https://posit-dev.github.io/yamark/usage.html#pre-commit) formats staged files. If a file changes, the commit stops so you can review and stage the edits.

### Markdown and Quarto

- Sentence wrapping now uses compact pipe tables. Widening a cell changes only its row. Use `--table-widths preserve` to keep the original widths.
- Yamark formats [leading `#|` options](https://posit-dev.github.io/yamark/reference-files.html#quarto-chunks) separately from code and prose. For example, `#| fig-width: [3,4]` becomes `#| fig-width: [3, 4]`. In top-level R chunks using knitr, `--prose-width` can also wrap long captions.
- Compact R and Python headers such as `{r,echo=FALSE}` now select the configured formatter. Yamark preserves blank lines that keep code comments from becoming chunk options.
- Fenced Markdown examples retain trailing spaces in YAML front matter.

### YAML

- Strings such as `"yes"` and `"off"` keep their quotes so Helm and kubectl read them as strings. Plain `yes` stays plain.
- A line starting with a configured template opener such as `{{` after optional whitespace leaves the entire file unchanged. Inline expressions such as `name: {{ value }}` still allow surrounding YAML to format.
- Trailing comments stay outside plain values such as `summary: It's sunny # note`.
- Tagged or anchored block scalars on the document marker line, such as `--- !!str |`, stay intact. Empty literal blocks targeted by an embedded formatter keep their block style.
- When a nested flow collection cannot expand at its final indentation, Yamark preserves the document instead of panicking.

## VS Code and Positron

The `Yamark: Open Filtered Working Tree Diff` command was removed with the Git filter.

[Full changelog](https://github.com/posit-dev/yamark/compare/v0.6.1...v0.7.0)
