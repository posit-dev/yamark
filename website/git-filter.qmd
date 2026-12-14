---
title: Removing the experimental Git filter
description: >-
  Remove the old Yamark driver from each clone and keep one Markdown
  layout.
---

Yamark has retired the experimental Git filter. If you used it, remove the driver before upgrading. Git can refuse to stage or check out files when a required driver is unavailable. These steps also work after you upgrade.

## Remove the driver

1. Save any uncommitted edits first. Check where Git registered the driver and where this clone keeps its local attributes.

   ```sh
   git config --show-origin --get-regexp '^filter\.yamark-md\.'
   git rev-parse --git-path info/attributes
   ```

2. For a driver installed by Yamark in this clone, remove its local configuration.

   ```sh
   git config --local --remove-section filter.yamark-md
   ```

   Repeat this in each clone. If you registered the driver elsewhere, remove it at the location reported by Git. Older installations also set `merge.renormalize`. Leave that setting in place if your repository needs it.

3. Remove the `filter=yamark-md` attribute from the local attributes file and any tracked `.gitattributes` files. Keep unrelated attributes on the same lines. Commit shared changes once for the repository.

4. Review `git diff` and `git diff --cached`. A working file may still use column wrapping while the index stores one sentence per line. Review those differences before staging anything.

## Choose a single layout

To keep diffs focused on the sentences you edit, set `wrap = "sentence:72"` under `[format]` in `yamark.toml`. Preview the changes with `yamark format --diff docs/`, using your own document directory. The same text now appears on disk and in Git, so you can use the regular VS Code diff.

You can [format on save, run the pre-commit hook, or check formatting in CI](usage.qmd#automation). Stage changes with your usual Git commands or editor.
