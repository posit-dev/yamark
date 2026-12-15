---
title: Usage
description: Install Yamark, format files, and choose an integration.
---

## Install

With [uv](https://docs.astral.sh/uv/) installed, run Yamark directly
from [PyPI](https://pypi.org/project/yamark/) without a separate
install:

```sh
uvx yamark format config.yaml docs/
```

This formats the selected files in place. To install a persistent
`yamark` command:

```sh
uv tool install yamark
```

The examples below use an installed `yamark` command. To keep running
from PyPI without installing it, replace `yamark` with `uvx yamark`.

The checkout pins Rust 1.98.1. Building from source requires Rust 1.98.1 or newer.
To build from a checkout, run:

```sh
cargo install --path .
```

## Format files

Format one or more files or directories in place:

```sh
yamark format config.yaml docs/
```

Format the current directory:

```sh
yamark format .
```

Use [`-g` or `--glob`](cli-help.qmd#file-globs) to format only Markdown files. The second command also selects Quarto files and skips directories named `template`.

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

By default, Markdown prose wraps at column 72 without forcing sentence
boundaries. Override this behavior with `--wrap`, for example:

```sh
yamark format --wrap sentence:88 docs/
```

Directory walks include hidden paths such as `.agents/skills` and respect `.gitignore`, `.ignore`, and global Git ignore files. Yamark skips common dependency directories and generated Quarto and pkgdown output by default.

## Automate formatting {#automation}

### Format on save

In VS Code or Positron, set Yamark as the default formatter for the languages you want it to handle and enable [format on save](editors.qmd#format-on-save). You can review the changes in your usual Git diff before staging them.

### Format staged files with pre-commit {#pre-commit}

Create `.pre-commit-config.yaml` in the repository root. If you already use [pre-commit](https://pre-commit.com/), add the Yamark entry to your existing `repos` list.

```yaml
repos:
  - repo: https://github.com/posit-dev/yamark
    rev: 6d2918e593cc1657a7d6a914507e29312f562e4a
    hooks:
    - id: yamark-format
```

The example pins the first commit with the hook. That revision supports `exclude` but rejects `include` and predates the default exclusions. To use `include` or rely on the default exclusions, set `rev` to a commit or release tag that supports them before installing the hook.

Install pre-commit if needed, then run `pre-commit install --install-hooks` once per clone.

```sh
uv tool install pre-commit
pre-commit install --install-hooks
```

Pre-commit builds Yamark from the pinned revision with Rust and caches the binary. On `git commit`, it sets aside unstaged changes and runs `yamark format` on the staged contents of [supported files](reference-files.qmd#files-and-regions) using your `yamark.toml`.

If formatting changes a file, the commit stops. Review the edits with `git diff`, stage the changes you want, and commit again. Use `git add -p` to keep unrelated edits out of the commit.

If unstaged edits conflict with formatting, pre-commit warns that it is rolling back fixes. It restores your edits and undoes the formatting. Set the unstaged edits aside, leaving the staged changes intact. Run `pre-commit run yamark-format`, review and stage the formatting, then commit before reapplying your edits.

### Check formatting in CI {#ci-and-stdin}

Run this from the repository root in CI so the check also covers contributors who haven't installed the hook.

```sh
yamark format --check .
```

The check leaves files unchanged and exits with status `1` if any selected file needs formatting. Use the same Yamark version and embedded formatters locally and in CI.

The hook passes staged files by name, including any ignored files that a directory walk skips. To check those files in CI, list them explicitly, for example `yamark format --check . ignored.md`.

## Preview changes and format stdin

Use `--diff` to preview changes without writing files. It reports the same exit status as `--check`. Use `--stdin-file-path` to format standard input.

```sh
yamark format --diff docs/
yamark format --stdin-file-path config.yaml < config.yaml
```

Convert JSON-family input from stdin to formatted YAML on stdout:

```sh
yamark to-yaml --stdin-file-path data.json5 < data.json5
```

The path is not read or written. Its suffix selects the exact JSON dialect.
This is a conversion, not source formatting.

For `yamark format`, use `--diagnostics` to explain preserved content. Use
`--skip-embedded-formatters` when another tool formats the same embedded code.

## Integrations

- [Examples](examples.qmd): focused before-and-after output from the current
  Yamark binary.
- [Directives](directives.qmd): put formatting choices beside content in
  Markdown, YAML, Python, and R files.
- [Editors](editors.qmd): VS Code, Positron, and compatible forks -
  commands, settings, format-on-save, formatter chaining, and logs.
- [Reference](reference.qmd): look up supported files and syntax, formatting
  settings, `yamark.toml`, directive grammar, and command behavior.
- [Command line](cli-help.qmd): modes, output, exit status, and generated
  `--help` for Yamark, `format`, and `to-yaml`.
- [Remove the old Git filter](git-filter.qmd) before upgrading an existing installation.
