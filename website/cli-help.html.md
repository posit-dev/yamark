---
title: Command line
description: Modes, output, exit status, and generated command-line help.
execute:
  echo: false
  warning: false
  message: false
  comment: ""
---



Use [Usage](usage.qmd) for common commands and
[Formatting settings](reference-options.qmd) to find a control by the output it
changes. This command-line interface (CLI) reference includes help screens
generated from the current Yamark binary.

## Modes, output, and status

| Mode | Files | stdout | stderr |
| --- | --- | --- | --- |
| `yamark format PATHS` | Writes changed files. | Summary. | Failures and requested diagnostics. |
| `yamark format --check PATHS` | Does not write. | - | Summary, failures, and requested diagnostics. |
| `yamark format --diff PATHS` | Does not write. | Unified diffs. | Summary, failures, and requested diagnostics. |
| `yamark format --stdin-file-path PATH` | Does not read or write `PATH`; uses it to select file-aware behavior for stdin. | Formatted content or the original bytes for an excluded path. | Failures and requested diagnostics. |
| `yamark to-yaml --stdin-file-path PATH` | Does not read or write `PATH`; uses its JSON-family suffix to parse stdin. | Formatted YAML only. | Failures. |

`--check` and `--diff` exit `1` when any selected file would change. Every mode
exits `1` when formatting fails and `0` on success otherwise. Invalid command
syntax exits `2`.

For help, run `yamark format --help`. In Yamark 0.6.1, bare `yamark format`
rewrites files in the current directory and its subdirectories.

In the development version documented here, bare `yamark format` shows help.
In-place formatting requires a path, even in a directory with a `yamark.toml`.
Use `yamark format .` to format the current directory and its subdirectories.
Use `yamark format --check .` to check those files or `yamark format --diff .`
to preview changes.
With `--check` or `--diff`, omitting the path selects the current directory
(`.`). Format path mode counts unsupported extensions as skipped without
failing. An unsupported `--stdin-file-path` is an error (exit `1`) unless the path is excluded by `--glob` or the [file selection rules](reference-config.qmd#excluded-files). For an excluded path, Yamark copies stdin to stdout byte for byte and exits `0`.

Format stdin mode rejects additional paths and cannot be combined with
`--check` or `--diff`. `yamark to-yaml` always reads stdin, requires a `.json`,
`.jsonc`, `.json5`, `.jsonl`, or `.ndjson` path hint, and never reads or writes
that path.

## File globs

Use `-g` or `--glob` to narrow the set of files for one run. Quote each glob so the shell passes it to Yamark unchanged. Escape a leading `#` as in `-g '\#notes.md'`.

```sh
yamark format -g '*.md' .
yamark format -g '*.{md,qmd}' -g '!template/' .
yamark format --check --glob '!*.generated.md' docs/
```

Globs use ripgrep syntax and are case-sensitive. A pattern without a slash matches names at any depth. Paths are relative to the working directory. For example, `!template/` skips every directory named `template`, while `!/template/` skips only the one in the working directory.

Repeat `-g` to combine patterns. If any positive patterns are present, a file must match one. A leading `!` excludes matches. The last matching glob wins, but Yamark never descends into an excluded directory. To keep one file in a directory, filter its contents instead, as in `-g '*.md' -g '!template/*.md' -g 'template/README.md'`.

Globs apply to explicit paths and to directory walks. They cannot select unsupported files or override ignore files during traversal or [exclusions](reference-config.qmd#excluded-files) in `yamark.toml`. With `--stdin-file-path`, Yamark returns the input unchanged when the path falls outside the selection.

## Generated help

### `yamark`

`````{=html}
<pre class="yamark-cli-help"><code>A fast formatter for YAML and Markdown.

Run `yamark &lt;COMMAND&gt; --help` for command-level help.

<span style='color: #5555FF; font-weight: bold;'>Usage:</span> <span style='color: #00BBBB; font-weight: bold;'>yamark</span> <span style='color: #555555;'>&lt;COMMAND&gt;</span>

<span style='color: #5555FF; font-weight: bold;'>Commands:</span>
  <span style='color: #00BBBB; font-weight: bold;'>format</span>
  <span style='color: #00BBBB; font-weight: bold;'>to-yaml</span>  Convert JSON-family input from stdin to formatted YAML
  <span style='color: #00BBBB; font-weight: bold;'>help</span>     Print this message or the help of the given subcommand(s)

<span style='color: #5555FF; font-weight: bold;'>Options:</span>
  <span style='color: #00BBBB; font-weight: bold;'>-h</span>, <span style='color: #00BBBB; font-weight: bold;'>--help</span>
          Print help (see a summary with '-h')
</code></pre>

`````

### `yamark format`

`````{=html}
<pre class="yamark-cli-help"><code><span style='color: #5555FF; font-weight: bold;'>Usage:</span> <span style='color: #00BBBB; font-weight: bold;'>yamark format</span> <span style='color: #555555;'>[OPTIONS]</span> <span style='color: #555555;'>[PATHS]...</span>

<span style='color: #5555FF; font-weight: bold;'>Arguments:</span>
  <span style='color: #555555;'>[PATHS]...</span>  Files or directories to format in place. Use '.' for the current directory

<span style='color: #5555FF; font-weight: bold;'>Options:</span>
      <span style='color: #00BBBB; font-weight: bold;'>--check</span>
      <span style='color: #00BBBB; font-weight: bold;'>--diff</span>
      <span style='color: #00BBBB; font-weight: bold;'>--diagnostics</span>
      <span style='color: #00BBBB; font-weight: bold;'>--stdin-file-path</span><span style='color: #555555;'> &lt;PATH&gt;</span>
  <span style='color: #00BBBB; font-weight: bold;'>-g</span>, <span style='color: #00BBBB; font-weight: bold;'>--glob</span><span style='color: #555555;'> &lt;GLOB&gt;</span>                  Filter paths by glob (repeatable, prefix with ! to exclude)
      <span style='color: #00BBBB; font-weight: bold;'>--config</span><span style='color: #555555;'> &lt;PATH&gt;</span>
      <span style='color: #00BBBB; font-weight: bold;'>--wrap</span><span style='color: #555555;'> &lt;WRAP&gt;</span>                  [default: 72]
      <span style='color: #00BBBB; font-weight: bold;'>--table-widths</span><span style='color: #555555;'> &lt;TABLE_WIDTHS&gt;</span>  Table widths: fit contents or preserve source widths [default: fit]
      <span style='color: #00BBBB; font-weight: bold;'>--canonical</span>
      <span style='color: #00BBBB; font-weight: bold;'>--preserve-footnotes</span>
      <span style='color: #00BBBB; font-weight: bold;'>--line-width</span><span style='color: #555555;'> &lt;LINE_WIDTH&gt;</span>      [default: 80]
      <span style='color: #00BBBB; font-weight: bold;'>--prose-width</span><span style='color: #555555;'> &lt;PROSE_WIDTH&gt;</span>    [default: 72]
      <span style='color: #00BBBB; font-weight: bold;'>--indent-width</span><span style='color: #555555;'> &lt;INDENT_WIDTH&gt;</span>  [default: 2]
      <span style='color: #00BBBB; font-weight: bold;'>--compact</span>
      <span style='color: #00BBBB; font-weight: bold;'>--skip-embedded-formatters</span>
  <span style='color: #00BBBB; font-weight: bold;'>-h</span>, <span style='color: #00BBBB; font-weight: bold;'>--help</span>                         Print help

In yamark.toml, [format] include selects files and exclude always wins.
Name a default exclusion in include to opt it back in. --glob only narrows the selection.</code></pre>

`````

### `yamark to-yaml`

`````{=html}
<pre class="yamark-cli-help"><code>Convert JSON-family input from stdin to formatted YAML

<span style='color: #5555FF; font-weight: bold;'>Usage:</span> <span style='color: #00BBBB; font-weight: bold;'>yamark to-yaml</span> <span style='color: #555555;'>[OPTIONS]</span> <span style='color: #00BBBB; font-weight: bold;'>--stdin-file-path</span><span style='color: #555555;'> &lt;PATH&gt;</span>

<span style='color: #5555FF; font-weight: bold;'>Options:</span>
      <span style='color: #00BBBB; font-weight: bold;'>--stdin-file-path</span><span style='color: #555555;'> &lt;PATH&gt;</span>
      <span style='color: #00BBBB; font-weight: bold;'>--config</span><span style='color: #555555;'> &lt;PATH&gt;</span>
      <span style='color: #00BBBB; font-weight: bold;'>--line-width</span><span style='color: #555555;'> &lt;LINE_WIDTH&gt;</span>      [default: 80]
      <span style='color: #00BBBB; font-weight: bold;'>--prose-width</span><span style='color: #555555;'> &lt;PROSE_WIDTH&gt;</span>    [default: 72]
      <span style='color: #00BBBB; font-weight: bold;'>--indent-width</span><span style='color: #555555;'> &lt;INDENT_WIDTH&gt;</span>  [default: 2]
      <span style='color: #00BBBB; font-weight: bold;'>--compact</span>
  <span style='color: #00BBBB; font-weight: bold;'>-h</span>, <span style='color: #00BBBB; font-weight: bold;'>--help</span>                         Print help</code></pre>

`````
