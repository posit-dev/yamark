---
title: Usage
description: Install Yamark, format files, and choose an integration.
---

## Install

Use [uv](https://docs.astral.sh/uv/) to preview changes with the [PyPI package](https://pypi.org/project/yamark/) without installing Yamark or writing files.

```sh
uvx yamark format --diff config.yaml docs/
```

Install the `yamark` command with `uv tool install yamark`, or replace `yamark` with `uvx yamark` in the examples below. To build from a checkout, run `cargo install --path .` with Rust 1.98.1 or newer.

## Format files

Pass files or directories to format them in place. Use `.` for the current directory and its subdirectories.

```sh
yamark format config.yaml docs/
yamark format .
```

Directory walks include hidden paths such as `.github/workflows` and respect `.gitignore`, `.ignore`, and global Git ignore files. Yamark skips common dependency directories and generated Quarto and pkgdown output by default.

Use [`-g` or `--glob`](cli-help.qmd#file-globs) to select files for one run. The first command selects `.md` files. The second adds `.qmd` files and skips directories named `template`.

```sh
yamark format -g '*.md' .
yamark format -g '*.{md,qmd}' -g '!template/' .
```

To use the second command’s globs across the project, set [`include` and `exclude`](reference-config.qmd#excluded-files) in `yamark.toml`.

```toml
[format]
include = ["*.{md,qmd}"]
exclude = ["template/"]
```

Markdown prose wraps at column 72 by default. Use `yamark format --wrap sentence:88 docs/` to start each sentence on a new line and wrap long sentences at column 88.

## Automate formatting {#automation}

### Format on save

In VS Code or Positron, set Yamark as the default formatter for the languages you want it to handle and enable [format on save](editors.qmd#format-on-save). You can review the changes in your usual Git diff before staging them.

### Format staged files with pre-commit {#pre-commit}

Create `.pre-commit-config.yaml` in the repository root. If you already use [pre-commit](https://pre-commit.com/), add the Yamark entry to your existing `repos` list.

```yaml
repos:
  - repo: https://github.com/posit-dev/yamark
    rev: 82fd3e30a31b418e6dabb28d73cd00b1be8ad60f
    hooks:
    - id: yamark-format
```

Install pre-commit if needed, then install the hook once per clone.

```sh
uv tool install pre-commit
pre-commit install --install-hooks
```

Pre-commit builds and caches Yamark from the pinned revision using Rust. On `git commit`, it sets aside unstaged changes and runs `yamark format` on the staged contents of [supported files](reference-files.qmd#files-and-regions) using your `yamark.toml`.

If formatting changes a file, the commit stops. Review the edits with `git diff`, stage the changes you want, and commit again. Use `git add -p` to keep unrelated edits out of the commit.

If unstaged edits conflict with formatting, pre-commit restores your edits and undoes the formatting. Set the unstaged edits aside, run `pre-commit run yamark-format`, then review and stage the formatting. Commit before reapplying your edits.

If you use a custom Git `core.hooksPath`, pre-commit refuses to install its hook. You can still run `pre-commit run yamark-format` on staged files.

### Check formatting in CI {#ci-and-stdin}

Run this from the repository root in CI so the check also covers contributors who haven't installed the hook.

```sh
yamark format --check .
```

The check leaves files unchanged and exits with status `1` if any selected file needs formatting. Use the same Yamark version and embedded formatters locally and in CI.

The hook passes staged files by name, including any ignored files that a directory walk skips. To check those files in CI, list them explicitly, for example `yamark format --check . ignored.md`.

## Preview changes and format stdin

Use `--diff` to preview changes without writing files. It has the same exit status as `--check`.

```sh
yamark format --diff docs/
```

For stdin, `--stdin-file-path` selects the file type without opening the path. The first command formats YAML. The second converts JSON5 to YAML. Both write to stdout.

```sh
yamark format --stdin-file-path config.yaml < config.yaml
yamark to-yaml --stdin-file-path data.json5 < data.json5
```

Add `--diagnostics` to `yamark format` to explain preserved content. Use `--skip-embedded-formatters` when another tool formats the same embedded code.

## Further reading

- See [Examples](examples.qmd) for before-and-after output.
- Use [Directives](directives.qmd) to control formatting within a file.
- See [Editors](editors.qmd) for VS Code and Positron settings, commands, and logs.
- Look up syntax and configuration in the [Reference](reference.qmd).
- See [Command line](cli-help.qmd) for exit status and generated `--help` for Yamark, `format`, and `to-yaml`.
- [Remove the old Git filter](git-filter.qmd) before upgrading if you enabled it.
