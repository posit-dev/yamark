---
title: Git Filter
description: Store Markdown sentence-per-line while editing column-wrapped files.
---

Yamark's experimental Git filter stores sentence-per-line Markdown in Git while
keeping the working tree column-wrapped. This can keep one-sentence edits
focused, but every clone needs local setup and other tools see the
column-wrapped files. The feature may change or be removed.

The filter only applies to paths matched by Git attributes.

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

It formats Markdown with column wrapping. Both directions use compact pipe-table
output to keep storage diffs small.

Yamark's clean and smudge commands and its round-trip checks skip external embedded formatters. Checkout applies the revision's formatting settings even before its tools are available. To format embedded code with those tools, run `yamark format <path>` in a trusted checkout. Git still runs custom clean or smudge commands you configure in your local Git settings.

The `setup`, `adopt`, and `join` commands require Git 2.27 or later so the process filter can identify the source tree or blob during checkout. Yamark reads the nearest tracked `yamark.toml` from that tree, so an exclusion for `NEWS.md` applies even if Git checks out `NEWS.md` first. If the tracked config is a symbolic link, its target must also be in the tree. With `core.symlinks=false`, Git checks out the link as a text file. Clean follows that link to the working-tree settings, including unstaged edits. An untracked `yamark.toml` can supply personal settings for both `git add` and `git restore`. Yamark uses it when it is closer to the file than the incoming revision’s nearest config, or when that revision has no config for the file. Configuration discovery stops at the worktree root.

Name the config file exactly `yamark.toml` in lowercase. Git stores filenames case-sensitively. On a case-insensitive filesystem, the filter checks the full config path against Git’s spelling. For exclusions and `[paths]` settings, clean and checkout use the Markdown path as Git records it. Clean reports a spelling conflict if Git would stage a file or directory under a different name. A case-only rename on disk can leave the old spelling in the index even after `git add -A`. To record the rename, use `git mv` to move the file or directory to a temporary name, then to the intended name.

For an index read such as `git cat-file --filters :doc.md`, Git supplies the blob without a source tree or a delay request. Yamark uses the staged settings if the incoming file matches the staged blob. A conflict in the staged config or its symlink target preserves the incoming bytes.

A config marked intent-to-add with `git add -N` supplies personal settings until you stage its contents. A staged empty config supplies the defaults for its directory.

A merge can change a file’s mode and exclusions while keeping its blob. When Git offers to delay a checkout without supplying the source tree, Yamark waits for Git to materialize the files. A sparse checkout can hide a tracked config, and a conflict can leave one side’s valid `yamark.toml` on disk. Yamark applies default column wrapping only in a full checkout when both the index and the working tree show no config for that path. Otherwise it preserves the incoming bytes. Git can make the same request for `git restore -- doc.md`, so this command can leave a file in its sentence-per-line storage form. To restore from a particular commit with its settings, specify the source, for example `git restore --source=HEAD -- doc.md`.

Invoking `yamark git-filter smudge` directly uses the working-tree config.

Unsupported paths fail. The filter is for Markdown-like files, not YAML or
source files.

## VS Code diff preview

Command-line `git diff` applies the clean filter to the working-tree side, so
it compares clean content with clean content. VS Code's built-in unstaged
preview instead reads the clean index blob and the smudged file on disk as
separate documents. That comparison can show wrapping changes across the file.

The Yamark VS Code extension contributes
`Yamark: Open Filtered Working Tree Diff`. Right-click a modified tracked file
under **Changes** and run that command. It reads the index with
`git cat-file --filters`, which applies the checkout filter, and opens a
smudged-to-smudged comparison against the working-tree file.

For files under **Staged Changes**, use VS Code's normal diff. VS Code reads
both HEAD and the index as clean Git blobs, so that comparison is already
clean-to-clean.

The Yamark command cannot replace VS Code's default row click or gutter
markers through the public extension API. The underlying VS Code behavior is
tracked in [microsoft/vscode#302990](https://github.com/microsoft/vscode/issues/302990).

## Adopt a repository

For a shared repository, the maintainer path is:

```sh
git switch -c adopt-yamark-filter
yamark git-filter adopt
git diff --cached
git commit -m "Normalize Markdown with yamark Git filter"
```

`adopt` requires a clean worktree. It writes shared `filter=yamark-md`
patterns to `.gitattributes`, installs the local filter driver, normalizes
tracked Markdown blobs into sentence-per-line storage, stages the normalized
files, and checks the codec invariant:

```text
clean(smudge(blob)) == blob
```

In a sparse checkout, include every path you want to adopt before running
`adopt` so Git can stage its normalized contents.

`adopt` and `join` process regular files in Git's index. Both skip symbolic links
and submodules. Changed files retain their local permissions and ownership.
If a file needs rewrapping and has multiple hard links, the command reports
the path and restores files it already changed. You can separate the links
and retry. If another Git operation stages changes during conversion,
Yamark stops before installing any working files. A concurrent index change
during installation or refresh leaves adoption staged for review.

If two tracked names such as `A.md` and `a.md` refer to the same file in
the temporary directory, `adopt` and `join` stop before installing files.
Choose a temporary directory on a filesystem that distinguishes the names.

Adoption stages `.gitattributes` and the normalized files together, using a private copy of the index. These updates skip `post-index-change` hooks. If adoption fails, rollback preserves independently staged edits. A file edited after installation keeps its newer contents during rollback. For each working file that `adopt` or `join` cannot restore, the error lists the path and gives a backup directory where the original bytes are saved under the same repository-relative name.

Use `--markdown-wrap-at-column <n>` to change the working-tree wrap width. Pass
paths to adopt only specific Markdown files:

```sh
yamark git-filter adopt content/blog/post/index.md
```

## Join a repository

Contributors should join only after the adoption commit is present in their
checkout:

```sh
git pull --ff-only
yamark git-filter join
```

`join` refuses when the current branch is behind its upstream. After the branch
is current, it installs the local filter driver, verifies committed blobs
round-trip, writes the column-wrapped working-tree view, and leaves
`git status --porcelain` clean.
In a sparse checkout, `join` also verifies the omitted Markdown files and
leaves them out of the working tree.

## Check in CI

Use `check` in CI to verify committed blobs still satisfy the clean/smudge
contract:

```sh
yamark git-filter check
```

The committed root `.gitattributes` must contain a `filter=yamark-md` rule. The check exercises Yamark’s built-in clean and smudge conversions on the selected regular Markdown files. Use a real checkout to exercise custom Git driver commands.

At startup, `check` resolves `HEAD` once. It uses that tree for the entire
check, including file selection, `.gitattributes`, `yamark.toml`, and Markdown
contents, even if the files are missing from the working tree.
Checking a commit leaves the index alone and skips its
`post-index-change` hooks. Git still applies its usual attribute
precedence, including overrides in `.git/info/attributes`. The check fails
if any selected file violates:

```text
clean(smudge(blob)) == blob
```

## Local setup

For personal experiments in the current repository, run:

```sh
yamark git-filter setup
```

This low-level command configures the filter driver and adds the default
Markdown patterns to `.git/info/attributes`. It does not create a shared
normalization commit. Pass paths to configure only those paths:

```sh
yamark git-filter setup content/blog/post/index.md
```

Use `--repo path/to/repo` when running from outside the repository. Use
`--markdown-wrap-at-column <n>` to change the working-tree wrap width.

Setup prints the local files and config keys it changed, plus the commands below
for undoing or bypassing the filter.

If you already have clean and smudge commands configured, add the
`filter.yamark-md.process` setting below to use the checkout tree's config.
`adopt`, `join`, and `setup` install this setting automatically.

To configure the same pieces manually, set the filter driver:

```sh
git config filter.yamark-md.clean "yamark git-filter clean --stdin-filename %f"
git config filter.yamark-md.smudge "yamark git-filter smudge --stdin-filename %f --markdown-wrap-at-column 72"
git config filter.yamark-md.process "yamark git-filter process"
git config filter.yamark-md.required true
```

Leave Git's `merge.renormalize` disabled when exclusions can differ between
branches. During a two-sided merge, renormalization can run historical blobs
through the current branch's clean filter and rewrite a file that the incoming
branch excludes. If an earlier Yamark installation set this option in your
clone, remove its setting with `git config --local --unset merge.renormalize`.

Use Git's usual unquoted `%f` as a separate filename argument in a custom clean or smudge command. Yamark's process filter also accepts `'%f'` and `"%f"` as whole arguments and passes a filename with spaces as one argument in all three forms. If a command relies on Git's substitution within a larger quoted shell expression, use Git's single-file drivers by running `git config --local --unset filter.yamark-md.process`. The configured clean and smudge commands then handle each file directly.

For personal use, add attributes to `.git/info/attributes`. For shared project
storage, use `yamark git-filter adopt` so the attributes and normalized blobs
land in the same commit. The shared attributes look like:

```gitattributes
*.md filter=yamark-md
*.qmd filter=yamark-md
*.Rmd filter=yamark-md
*.rmd filter=yamark-md
```

If you use low-level local setup on existing tracked files, normalize the index
explicitly:

```sh
git add --renormalize .
```

Review the staged diff before committing the renormalization.

## Undo

To remove the local setup created by `yamark git-filter setup`, run:

```sh
yamark git-filter teardown
```

This unsets the local filter config and removes simple
`filter=yamark-md` lines from `.git/info/attributes`. If your repository has
committed `filter=yamark-md` rules in `.gitattributes`, edit that file directly.

To stage one file exactly as it appears in the working tree without running the
clean filter for that `git add`, use:

```sh
git -c filter.yamark-md.clean=cat add NEWS.md
```

## Per-file control

Git attributes choose which paths use the filter. Put more specific rules after
broad ones:

```gitattributes
*.md filter=yamark-md
NEWS.md -filter
```

Use this when a file should stay out of the clean/smudge flow. For example, if
`NEWS.md` should stay column-wrapped in both the working tree and the index,
exclude it from the filter and use the normal formatter:

```sh
yamark format --wrap 72 NEWS.md
git add NEWS.md
```

Use `<!-- fmt: skip file -->` inside a Markdown file when the file should still
pass through the filter but Yamark should preserve its contents. A file matched
by [`exclude`](reference-config.qmd#excluded-files) in `yamark.toml` also passes
through the filter byte for byte, so it need not be UTF-8.

### Refresh a file after changing exclusions

If two commits differ only in `yamark.toml`, Git can leave an unchanged
Markdown blob on disk with its old wrapping. The next `git add` can then stage
that wrapping as an edit to a newly excluded file.

To see the working-tree version produced by the staged rules, run:

```sh
git checkout-index --temp -- NEWS.md
```

Git writes a temporary file and prints its name alongside `NEWS.md`. Compare
the two files. If you have local edits, copy them into the temporary file
before replacing `NEWS.md` with it. This refresh leaves the index intact.

## Diff shape

Without the filter, editing one sentence inside a wrapped paragraph can modify
every physical line in the paragraph.

```diff
-Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do
-eiusmod tempor incididunt ut labore et dolore magna aliqua. Ut
-enim ad minim veniam, quis nostrud exercitation ullamco laboris.
+Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do
+eiusmod tempor incididunt ut labore et dolore magna aliqua. The
+second sentence is the one that actually changed in this commit.
```

With the filter, the stored form is sentence-per-line, so the changed sentence
is the changed line.

```diff
-Ut enim ad minim veniam, quis nostrud exercitation ullamco laboris.
+The second sentence is the one that actually changed in this commit.
```

## Notes

Every clone that wants the working-tree view needs the `git config` commands.
The `.gitattributes` file selects paths, but it does not define the filter
driver by itself.

To keep the repository storage form the same as the working-tree form, use a
pre-commit hook or run `yamark format --check .` in CI.
