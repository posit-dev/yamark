---
title: Git Filter
description: Store Markdown sentence-per-line while editing column-wrapped files.
---

Yamark's experimental Git filter stores sentence-per-line Markdown in Git while keeping the working tree column-wrapped. This can keep one-sentence edits focused, but every clone needs local setup and other tools see the column-wrapped files. The feature may change or be removed.

Git attributes select the files to filter. The filter uses the supplied content, built-in formatting rules, and document directives. It does not read `yamark.toml` or run external embedded formatters. This keeps checkout independent of whether Git has already written the incoming configuration file.

## Behavior

`clean` runs when content moves from the working tree into the index:

```sh
yamark git-filter clean --stdin-filename docs/file.md
```

It formats Markdown with sentence wrapping.

`smudge` runs when content moves from the index into the working tree:

```sh
yamark git-filter smudge --stdin-filename docs/file.md --markdown-wrap-at-column 72
```

It formats Markdown with column wrapping. Both directions use compact pipe-table output to keep storage diffs small. The filename selects the file kind and appears in diagnostics. The filter does not read the file on disk.

The filter accepts UTF-8 Markdown-like files. Unsupported paths and invalid UTF-8 fail. Exclude other files with Git attributes so Git does not invoke Yamark for them.

The filter accepts formatter names defined only in your project. For example, `# fmt: embedded probe` in front matter still requires a YAML literal block scalar. The filter leaves its code alone even when `probe` is unavailable. The same applies to a named code fence targeted by `<!-- fmt: markdown -->`. Use `yamark format` to validate formatter names against your project configuration.

The filter keeps options on the opening line of a named code fence even if it exceeds the checkout width. It formats the bodies of recognized Markdown and YAML fences. In Markdown chunks, leading Quarto `#|` option lines stay separate from the prose.

## Configure a shared repository

Start with a clean worktree and index so you can review renormalization on its own. Add the desired rules to the tracked `.gitattributes`, keeping any existing rules. This example excludes `NEWS.md`.

```gitattributes
*.md filter=yamark-md
*.qmd filter=yamark-md
*.Rmd filter=yamark-md
*.rmd filter=yamark-md
NEWS.md -filter
```

Configure the driver in each clone.

```sh
git config --local filter.yamark-md.clean "yamark git-filter clean --stdin-filename %f"
git config --local filter.yamark-md.smudge "yamark git-filter smudge --stdin-filename %f --markdown-wrap-at-column 72"
git config --local filter.yamark-md.required true
```

From the repository root, stage the attributes and normalize the tracked content. The second command restages all tracked files, so keep other changes out of this commit.

```sh
git add -- .gitattributes
git add --renormalize .
git diff --cached
```

Review the staged diff before committing. Then check the committed files.

```sh
git commit -m "Normalize Markdown with yamark Git filter"
yamark git-filter check
```

Contributors install Yamark and run the same three `git config` commands in their clones, then run `yamark git-filter check`. Shared `.gitattributes` rules do not install a driver. Installing it and staging files leave working files unchanged. Git applies the smudge filter when it next checks out a filtered file.

Use the manual driver configuration for shared repositories. The `setup` command below adds local attribute rules that can override shared exclusions.

## Check in CI

Verifying committed blobs requires Git 2.40 or later.

```sh
yamark git-filter check
```

The command captures the `HEAD` tree once and uses it for regular Markdown paths, tracked attributes, and blob contents. Git's normal attribute precedence still applies, including `.git/info/attributes` and global attributes. Changes to the index or working files do not change which committed tree is checked. Symlinks and submodules are not selected.

Each selected blob must round-trip unchanged.

```text
clean(smudge(blob)) == blob
```

It uses Yamark's built-in conversions without reading `yamark.toml` or running configured Git filter commands. It leaves the index and working files alone. A custom Git filter command is outside this check's contract. Use `--markdown-wrap-at-column <n>` if the installed smudge driver uses a width other than 72.

## Local setup

You can try the filter locally in the current repository.

```sh
yamark git-filter setup
```

This configures the local filter driver and adds default Markdown patterns to `.git/info/attributes`. It does not stage content or rewrite working files. To try it on a single file, pass its path.

```sh
yamark git-filter setup content/blog/post/index.md
```

Use `--repo path/to/repo` when running from outside the repository. Use `--markdown-wrap-at-column <n>` to change the working-tree wrap width. Setup prints the local attribute file it changed, plus commands for undoing or bypassing the filter.

To normalize existing tracked files after local setup, start with a clean worktree and index, then run `git add --renormalize .` and review the staged diff before committing. Setup and teardown leave `merge.renormalize` under repository control.

## Per-file control

Put specific exclusions after broad filter rules in `.gitattributes`, or in `.git/info/attributes` for personal use.

```gitattributes
*.md filter=yamark-md
NEWS.md -filter
```

Git leaves `NEWS.md` out of the filter. This also works for non-UTF-8 files. If `NEWS.md` is UTF-8, you can format it normally and keep the same wrapping in Git and on disk.

```sh
yamark format --wrap 72 NEWS.md
git add NEWS.md
```

Use `<!-- fmt: skip file -->` inside UTF-8 Markdown when the file should still pass through the filter but Yamark should preserve its contents. Other supported document directives remain available. Settings in `yamark.toml`, including exclusions, abbreviations, template delimiters, path overrides, and embedded formatter commands, do not affect the Git filter.

## Upgrade from the previous experiment

The `adopt` and `join` commands have been removed. Use the explicit Git steps above to install the driver and review a normalization commit. Yamark no longer manages checkout rewrites, staging, or rollback for these operations.

Before upgrading a repository that relies on `[format] exclude` for the filter, add equivalent `-filter` rules to `.gitattributes` or `.git/info/attributes`. Otherwise a future `git add` or checkout may reformat those files or fail on non-UTF-8 input. Ordinary `yamark format` and editor formatting continue to honor `yamark.toml`.

Existing clean and smudge driver commands still work. Review a fresh renormalization diff if the filter previously used settings from `yamark.toml`. Changing the installed wrap width does not refresh existing files automatically.

## Undo

To remove the local setup created by `yamark git-filter setup`, run:

```sh
yamark git-filter teardown
```

This unsets the local clean, smudge, and required filter config and removes simple `filter=yamark-md` lines from `.git/info/attributes`. If your repository has committed filter rules in `.gitattributes`, edit that file directly. Teardown leaves working files and staged content as they are.

You can bypass the clean filter for a single `git add`. Git's other conversions, including line endings, still apply.

```sh
git -c filter.yamark-md.clean=cat add NEWS.md
```

## VS Code diff preview

Command-line `git diff` applies the clean filter to the working-tree side, so it compares clean content with clean content. VS Code's built-in unstaged preview instead reads the clean index blob and the smudged file on disk as separate documents. That comparison can show wrapping changes across the file.

The Yamark VS Code extension contributes `Yamark: Open Filtered Working Tree Diff`. Right-click a modified tracked file under **Changes** and run that command. It reads the index with `git cat-file --filters`, which applies the checkout filter, and opens a smudged-to-smudged comparison against the working-tree file.

For files under **Staged Changes**, use VS Code's normal diff. VS Code reads both HEAD and the index as clean Git blobs, so that comparison is already clean-to-clean.

The Yamark command cannot replace VS Code's default row click or gutter markers through the public extension API. The underlying VS Code behavior is tracked in [microsoft/vscode#302990](https://github.com/microsoft/vscode/issues/302990).

## Diff shape

Without the filter, editing one sentence inside a wrapped paragraph can modify every physical line in the paragraph.

```diff
-Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do
-eiusmod tempor incididunt ut labore et dolore magna aliqua. Ut
-enim ad minim veniam, quis nostrud exercitation ullamco laboris.
+Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do
+eiusmod tempor incididunt ut labore et dolore magna aliqua. The
+second sentence is the one that actually changed in this commit.
```

With the filter, the stored form is sentence-per-line, so the changed sentence is the changed line.

```diff
-Ut enim ad minim veniam, quis nostrud exercitation ullamco laboris.
+The second sentence is the one that actually changed in this commit.
```

To keep the repository storage form the same as the working-tree form, use a pre-commit hook or run `yamark format --check .` in CI.
