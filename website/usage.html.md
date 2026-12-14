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

## Format files as you stage them {#staging}

Git has no built-in hook that runs just before `git add`. With Git 2.54 or
later, you can define a [custom hook](https://git-scm.com/docs/git-hook#_wrappers)
and call it with `git yamark-add`. Run these commands once per clone in a
POSIX shell or Git Bash.

```sh
git config --local hook.yamark-format.event yamark-add
git config --local hook.yamark-format.command 'yamark_add() {
  cd "./$GIT_PREFIX" &&
  yamark format -- "$@" &&
  git --literal-pathspecs add -- "$@"
}
yamark_add'
git config --local alias.yamark-add 'hook run --allow-unknown-hook-name yamark-add --'
```

Pass the names of the files you want to stage in full. Yamark formats them
in place using your `yamark.toml`. The hook only runs `git add` if formatting
succeeds. Review the result before committing.

```sh
git yamark-add docs/guide.md post.qmd
git diff --cached
```

Ordinary `git add`, editor staging, and `git commit` bypass this hook.
To stage only some changes in a file, run `yamark format docs/guide.md` and then
`git add -p -- docs/guide.md` to choose individual changes.
To check formatting for everyone, run `yamark format --check .` in CI.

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
