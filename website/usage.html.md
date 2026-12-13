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

By default, Markdown prose wraps at column 72 without forcing sentence
boundaries. Override this behavior with `--wrap`, for example:

```sh
yamark format --wrap sentence:88 docs/
```

Directory traversal skips hidden paths and respects `.gitignore`,
`.ignore`, and global Git ignore files by default. Pass a hidden path
explicitly to format it. To have Yamark skip a file even when it is
passed explicitly or from an editor, list it under
[`exclude`](reference-config.qmd#excluded-files) in `yamark.toml`.

## CI and stdin

Use check, diff, or stdin modes for integrations:

```sh
yamark format --check docs/
yamark format --diff docs/
yamark format --stdin-file-path config.yaml < config.yaml
```

`--check` and `--diff` do not write files. Both exit `1` when any
selected file would change.

Convert JSON-family input from stdin to formatted YAML on stdout:

```sh
yamark to-yaml --stdin-file-path data.json5 < data.json5
```

The path is not read or written. Its suffix selects the exact JSON dialect.
This is a conversion, not source formatting.

For `yamark format`, use `--diagnostics` to explain preserved content. Use
`--skip-embedded-formatters` when another tool formats the same embedded code.

## Format staged Markdown before committing {#pre-commit}

To format the Markdown files you stage, install [pre-commit](https://pre-commit.com/) 4.4 or later and put `yamark` on your `PATH`. Add this local hook to `.pre-commit-config.yaml` in the repository root.

```yaml
repos:
  - repo: local
    hooks:
    - id: yamark
      name: Format Markdown with Yamark
      language: unsupported
      entry: yamark format --
      files: (?i)\.(md|qmd|rmd)$
```

Run `pre-commit install` once in each clone. The hook runs when you commit, after `git add`. It temporarily sets aside unstaged changes and runs Yamark on the staged files. If formatting changes a file, the commit stops. Review the diff, stage the changes you want, and commit again. Use `git add -p` for partially staged files.

The hook uses your `yamark.toml`. To start each sentence on a new line and wrap long sentences at 72 columns, set `wrap = "sentence:72"` under `[format]`. For a check that also covers contributors without the hook, run `yamark format --check .` in CI.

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
