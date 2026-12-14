---
title: Removing the experimental Git filter
description: >-
  Remove the old Yamark driver from each clone and keep one Markdown
  layout.
---

Yamark has retired the experimental Git filter. If you used it, remove the driver before upgrading. Git can refuse to stage or check out files when a required driver is unavailable. These steps also work after you upgrade.

## Remove the driver

1. Commit your edits or back them up outside the repository first. Check where Git registered the driver and where this clone keeps its local attributes.

   ```sh
   git config --show-origin --get-regexp '^filter\.yamark-md\.'
   git rev-parse --git-path info/attributes
   ```

2. For a driver installed by Yamark in this clone, remove its local configuration.

   ```sh
   git config --local --remove-section filter.yamark-md
   ```

   Repeat this in each clone. If you registered the driver elsewhere, remove it at the location reported by Git. Older installations also set `merge.renormalize`. Leave that setting in place if your repository needs it.

3. Remove the `filter=yamark-md` attribute from the local attributes file and any tracked `.gitattributes` files. Keep unrelated attributes on the same lines.

4. If CI runs `yamark git-filter check`, remove that step when you commit the shared attribute changes. Once the files use a single layout, you can [check formatting in CI](usage.qmd#ci-and-stdin) with `yamark format --check .`.

## Choose a single layout

A file can still be column-wrapped on disk while Git stores one sentence per line. Git caches file metadata, so `git diff` and ordinary `git add` can miss this difference after you remove the filter.

Choose the wrapping you want to keep in `yamark.toml`. For example, set `wrap = "sentence:72"` under `[format]` to keep diffs focused on the sentences you edit. Preview the result with `yamark format --diff docs/guide.md`, substituting a previously filtered file.

Once you're happy with the layout, format the file and have Git read it again. `--renormalize` stages the entire file, so set aside any unrelated edits first.

```sh
yamark format docs/guide.md
git add --renormalize -- docs/guide.md
git diff --cached -- docs/guide.md
```

Repeat for the other previously filtered files. Review the staged changes before committing.

You can [format on save or run the pre-commit hook](usage.qmd#automation). Stage changes with your usual Git commands or editor.
