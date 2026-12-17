---
title: Configuration
description: Discovery and the complete yamark.toml schema.
---

Yamark discovers `yamark.toml` from each formatted file's directory upward. It
uses only the nearest file; it does not merge ancestor configs.

For files inside a [directory excluded by default](#default-exclusions), `yamark format` starts its search above that directory. This keeps a config copied into generated output from changing which files the project formats.

With `--glob`, Yamark reports errors in a discovered config only when a supported file matches the globs and uses that config. Pass `--config path/to/yamark.toml` to use one explicit file for every selected path. Yamark validates that file even when no files match.

If the config file is a symbolic link, Yamark resolves `include`, `exclude` and `[paths]` relative to the directory containing the link. For example, if `project/yamark.toml` points to shared settings, `/NEWS.md` in `exclude` skips `project/NEWS.md`.

The top-level tables are `[format]`, `[template]`, `[embedded]`, and `[paths]`.

## `[format]`

```toml
[format]
wrap = "sentence:88"
compact = true
markdown_horizontal_rule = "***"
```

| Key | Type and values | Effect when present |
| --- | --- | --- |
| `wrap` | String: `none`, `paragraph`, `sentence`, `sentence:<n>`, or a positive integer. | Sets Markdown wrapping. An explicit `--wrap` value overrides it. |
| `table_widths` | String: `"fit"` or `"preserve"`. | Fits Markdown tables to their contents by default, or retains source widths. With sentence wrapping, `"fit"` uses [compact pipe tables](reference-options.qmd#table-widths). An explicit `--table-widths` overrides the config. Document settings and scoped directives take precedence over both. |
| `compact` | Boolean. | Enables or disables eligible YAML block-to-flow compaction. `--compact` still enables compact mode when this is `false`. |
| `skip_embedded_formatters` | Boolean. Defaults to `false`. | Set to `true` or pass [`--skip-embedded-formatters`](reference-options.qmd#execution-controls) to skip all external formatters. Yamark still formats Markdown and YAML. |
| `markdown_horizontal_rule` | String: `"---"` or `"***"`. | Chooses the marker Yamark emits for normalized Markdown horizontal rules. |
| `include` | Array of positive globs. | Selects only matching files. See [File selection](#excluded-files). |
| `exclude` | Array of globs. | Leaves matching files unformatted, even when included. |

See [Formatting settings](reference-options.qmd) for built-in defaults and the
other surfaces that expose these behaviors.

### File selection {#excluded-files}

Use `include` to select files and `exclude` to remove files from that selection. **`exclude` always wins.** The order of the two keys in TOML makes no difference.

```toml
[format]
include = ["*.{md,qmd}"]
exclude = ["template/", "*.generated.md", "/NEWS.md"]
```

Omitting `include` selects all [supported files](reference-files.qmd#files-and-regions) subject to the defaults below. An empty list selects nothing. To narrow a single run further, pass [`-g` or `--glob`](cli-help.qmd#file-globs). A CLI glob cannot restore a file excluded by the project.

#### Default exclusions

Yamark visits hidden paths such as `.agents/skills` and `.github/workflows`. It skips the following paths by default. Yamark ignores ASCII case when matching the directory names and the `.html.md` suffix in this table.

| Source | Paths skipped |
| --- | --- |
| Quarto | `.quarto/`, `_freeze/`, `_site/`, `_book/`, `site_libs/`, and `name.html.md` next to `name.qmd` |
| pkgdown | A directory containing both `pkgdown.yml` and `index.html`. An ordinary `docs/` directory stays eligible. |
| R | `renv/`, `revdep/`, `.Rproj.user/` |
| Python | `.venv/`, `venv/`, `site-packages/`, `.tox/`, `.nox/` |
| JavaScript | `node_modules/` |

To add one file to the defaults, name it alongside `**/*`.

```toml
[format]
include = ["**/*", "_site/README.md"]
```

This selects the usual files plus `_site/README.md`. Other files in `_site/` stay excluded. To select **only** that file, use `include = ["_site/README.md"]`.

An inclusion must spell out the path through the skipped directory before the first wildcard. For example, `_site/**/*.md` selects Markdown files in that directory, while `*.md` leaves it alone. Name a Quarto intermediate such as `guide.html.md` in full to select it. Use `exclude` for custom output directories.

Yamark always skips version control metadata under `.git/`, `.hg/`, `.svn/`, `.jj/`, and `.sl/`, regardless of ASCII case.

#### Pattern rules

Both lists use the same case-sensitive ripgrep glob syntax as [`--glob`](cli-help.qmd#file-globs). Config globs are relative to the directory containing `yamark.toml` or the file passed with `--config`. They match symbolic links by their written names and never match paths outside the config directory. A name without a slash matches at any depth. A leading slash anchors the glob to the config directory. A trailing slash selects a directory and its contents.

Use positive globs in `include`. Within `exclude`, a later `!` pattern can undo an earlier file match, as in `exclude = ["drafts/*.md", "!drafts/README.md"]`. A `!` pattern cannot restore a file below an excluded directory.

Braces specify alternatives. For example, `*.{md,qmd}` matches both Markdown and Quarto files. Character classes stay within a path component. The glob `[[:digit:]]*.md` matches `1-report.md`, and `[-ac].md` matches `-.md`, `a.md`, and `c.md`.

Escape literal braces and a leading `#` with a backslash. TOML single quotes preserve the backslash, as in `exclude = ['\{draft,final\}.md', '\#notes.md']`. Yamark rejects empty globs, unescaped leading `#` characters, and unclosed character classes.

#### Ignore files and explicit paths

Yamark checks `.gitignore`, `.ignore`, and global Git ignore files for entries below the directory where a walk starts. An `include` pattern cannot restore an ignored entry.

Passing a directory explicitly starts a walk there even if the directory itself is ignored. For example, if `.gitignore` contains `/generated/`, `yamark format .` skips that directory, but `yamark format generated/` can rewrite files inside it. Ignore rules for individual entries still apply.

Passing a file explicitly or using `--stdin-file-path` bypasses ignore files. Yamark's default exclusions, `include`, `exclude`, and `--glob` still apply to all of these commands.

| Selection | Result for an excluded file |
| --- | --- |
| Directory traversal or an explicit path | Yamark counts the file as skipped without reading or writing it. Files inside directories skipped during traversal do not enter the count. |
| `--stdin-file-path` | Yamark writes stdin to stdout byte for byte without decoding it and exits with status 0. The input need not be UTF-8. |

[Editors](editors.qmd#excluded-files) format through `--stdin-file-path`, so
Yamark leaves an excluded file unchanged during Format Document and
format-on-save. A configured next formatter still runs.
`yamark to-yaml` ignores both selection lists.

### `[format.abbreviations]`

```toml
[format.abbreviations]
add = ["Tab.", "Thm."]
remove = ["Inc."]
```

| Key | Type | Effect |
| --- | --- | --- |
| `add` | Array of strings. | Treats each listed word as an abbreviation when wrapping: it does not end a sentence and stays on the same line as the following word. |
| `remove` | Array of strings. | Treats each listed word as an ordinary word when wrapping, so its period ends a sentence. |

Each word consists of letters, digits, and periods and ends with a period. A
word in both lists is an error. A correction replaces the built-in
[abbreviation rule](reference-options.qmd#wrapping-values) for its word. A
[`fmt: abbreviations.add` or `fmt: abbreviations.remove`
directive](reference-directives.qmd#markdown-targets-and-settings) that names
the same word overrides the configured correction within the directive's scope.

## `[template]`

Template delimiters mark regions Yamark must preserve because rendering can
change the host language. The defaults are `{{ }}`, `{% %}`, `{# #}`, and
`<% %>`.

| Key | Type | Effect |
| --- | --- | --- |
| `add_delimiters` | Array of `{ open, close }` tables. | Appends to the delimiters active at this layer, after `replace_delimiters` if both keys are present. |
| `replace_delimiters` | Array of `{ open, close }` tables. | Replaces the delimiters active at this layer before any additions. |

Add a delimiter pair:

```toml
[template]
add_delimiters = [
  { open = "<<", close = ">>" }
]
```

Replace the defaults:

```toml
[template]
replace_delimiters = [
  { open = "[[", close = "]]" }
]
```

Every entry must contain non-empty `open` and `close` strings.

Yamark leaves a `.yaml` or `.yml` file unchanged if any line starts with a
configured opener after optional whitespace. Even an unmatched opener inside a
multiline string counts. An inline expression such as `name: {{ value }}` lets
Yamark format the rest of the file. This check uses the file's effective
`yamark.toml` settings and runs before Yamark reads `fmt:` directives.

In Markdown paragraphs and supported prose containers, including lists and
blockquotes, a complete single-line expression is one opaque word. Yamark
preserves every byte inside it and wraps the surrounding prose normally. For
example, `{{ render("keep   this") }}` can occupy its own line or exceed the
requested width, just like a long word. Function calls, quoted arguments,
escaped quotes, and nested braces are supported. A closing delimiter inside a
single- or double-quoted argument does not end the expression. For `{#` / `#}`
comments, the first literal `#}` ends the token; quotes, apostrophes, and braces
inside have no special meaning. Yamark only recognizes boundaries; it does not
interpret or evaluate template languages.

Configured openers take precedence over Markdown inline syntax. When several
pairs match an opener, the first complete closing boundary ends the token. File
directives apply to earlier content too, including nested Markdown blocks.

A template-only source line does not preserve placement. With `--wrap sentence`:

<!-- fmt: skip -->

```markdown
Before
{{ render("keep   this") }}
after.
```

becomes:

```markdown
Before {{ render("keep   this") }} after.
```

Wrapping still respects explicit hard breaks, blank lines, and block boundaries.
Use `fmt: skip`, `fmt: off`/`fmt: on`, or `fmt: skip file` to preserve layout.
Multiline expressions, templates nested in Markdown links or emphasis, and
otherwise unsupported Markdown blocks retain their existing preservation
policy. Template settings do not change how Yamark handles headings, tables,
host-language eligibility, or standalone shortcode tokens.

## `[embedded]`

Each child table maps a directive or fence name to a formatter that reads stdin
and writes stdout. It accepts exactly one key: the required `formatter` key.

```toml
[embedded.python]
formatter = "ruff"

[embedded.r]
formatter = "air"

[embedded.sql]
formatter = { command = ["sqlfmt", "--filename", "{path}"], path_suffix = ".sql" }
```

`formatter` accepts either a built-in shorthand or a custom formatter table.
Built-in shorthands are:

- `ruff`
- `air`
- `mdformat`
- `prettier-json`, `prettier-jsonc`, and `prettier-json5`
- `prettier-graphql`
- `prettier-css`, `prettier-scss`, `prettier-less`, and `prettier-postcss`
- `prettier-html`
- `prettier-js`, `prettier-jsx`, `prettier-ts`, and `prettier-tsx`

A custom formatter table requires both `command` and `path_suffix` and accepts
no other keys:

| Key | Requirement |
| --- | --- |
| `command` | A non-empty argv array of strings. It is not a shell command. At least one complete argv item must be `{path}`. |
| `path_suffix` | A non-empty suffix appended to the synthetic path passed to the formatter. |

`{path}` cannot be embedded inside another argv item.

Built-in formatters are optional. A configured formatter is also optional when
its command's first argv item is exactly `ruff`, `air`, `mdformat`, or
`prettier`. For either kind, a missing executable or nonzero exit preserves the
target and emits a note only with `--diagnostics`. Any other configured
formatter treats either condition as an error. A successful process may close
stdin before reading all input; its output still receives normal validation.
A successful process that writes to stderr is always an error. Other
stdin-write errors remain failures.

Embedded formatter names must be non-empty and trimmed. `skip`, `skip file`,
`off`, `on`, and `table` are reserved directive names.

To skip both built-in and configured external formatters for the project, set this option under [`[format]`](#format).

```toml
[format]
skip_embedded_formatters = true
```

## `[paths]`

Path keys are relative to the directory containing `yamark.toml`. They must not
be empty or absolute and must not contain `..`.

```toml
[paths."docs".template]
add_delimiters = [
  { open = "<<", close = ">>" }
]

[paths."prompts".embedded_markdown.template]
add_delimiters = [
  { open = "[[", close = "]]" }
]
```

| Table | Effect |
| --- | --- |
| `paths.<path>.template` | Adds or replaces generic template delimiters for matching files. |
| `paths.<path>.embedded_markdown.template` | Adds or replaces delimiters only for Markdown embedded in source strings or comments. |

Both template tables accept `add_delimiters` and `replace_delimiters` with the
same entry schema as top-level `[template]`. Yamark starts with the top-level
delimiters, then applies matching path layers from the shallowest path to the
deepest. Each `replace_delimiters` discards delimiters accumulated by earlier
layers before that layer's `add_delimiters` are appended.

Configured embedded-Markdown delimiters do not apply inside Python f-strings.
Those strings preserve Python `{...}` expressions instead.
