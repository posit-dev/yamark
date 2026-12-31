---
title: Supported files and syntax
description: Files, nested regions, syntax behavior, layout repair, and failure boundaries.
---

Use this page to determine what Yamark selects and what it does with a specific
construct. [Formatting settings](reference-options.qmd) describes how to change
the output.

## Files and regions

| Input | What Yamark formats | Selection |
| --- | --- | --- |
| `.yaml` and `.yml` | The whole YAML stream. | Automatic for path-aware formatting. |
| `.md`, `.qmd`, `.Rmd`, and `.rmd` | Markdown, YAML front matter, and recognized fenced content. | Automatic, except constructs described as preserved below. |
| `.py`, `.R`, and `.r` | `#|` hashpipe YAML blocks, marked Markdown comments or strings, and marked external-formatter targets. | Hashpipe blocks are automatic; other targets require a `fmt:` directive. Surrounding source code is unchanged. |
| `.json`, `.jsonc`, `.json5`, `.jsonl`, and `.ndjson` | A YAML projection of the whole JSON-family input. | Explicit through `yamark to-yaml` or `Yamark: View JSON as YAML`. Normal formatting does not select these files. |
| Markdown fences named `yaml`, `yml`, `markdown`, or `md` | YAML, or recursively formatted Markdown. | Automatic unless the fence is locally skipped. |
| Markdown source fences | Python, R, JSON, GraphQL, CSS, HTML, JavaScript, TypeScript, and related aliases. | Delegated when a matching embedded formatter is available. |
| YAML scalars tagged `!markdown` or `!md` | The scalar value as Markdown. | Explicit tag. |
| YAML scalars following `# fmt: markdown` | The scalar value as Markdown. | Explicit directive. |
| YAML literal scalars following `# fmt: <name>` or `# fmt: embedded <name>` | The scalar value through a built-in or configured embedded formatter. | Explicit directive. |

Extension matching is ASCII case-insensitive. Use [`--glob`](cli-help.qmd#file-globs) to narrow the selection with case-sensitive patterns for one run. In path mode, unsupported extensions are counted as skipped and do not make the run fail. An unsupported `--stdin-file-path` is an error unless the path is excluded.

Directory walks include hidden paths and respect `.gitignore`, `.ignore`, and global Git ignore files. The [file selection rules](reference-config.qmd#excluded-files) in `yamark.toml` and the default exclusions also apply to explicit paths and `--stdin-file-path`.

## JSON-to-YAML projection

Formatting preserves the source language and produces output that can replace
the input. JSON-to-YAML projection has a different contract: it parses a
JSON-family input and emits formatted YAML for inspection or conversion.

Use `yamark to-yaml --stdin-file-path` to project JSON-family input from stdin
to formatted YAML on stdout:

```sh
yamark to-yaml --stdin-file-path data.json < data.json
```

The command does not read or write the path. It uses the extension to select
one exact input grammar:

| Extension | Accepted input |
| --- | --- |
| `.json` | Strict JSON. |
| `.jsonc` | JSON with line comments, block comments, and trailing commas. Other JSON5 syntax is rejected. |
| `.json5` | JSON5 strings, identifiers, numbers, comments, and trailing commas. |
| `.jsonl` and `.ndjson` | One strict JSON value per physical line. Blank records are rejected. |

Object member order and duplicate names are preserved. JSON and JSONC keep the
source spelling of numbers. JSON5 spellings that YAML would interpret
differently are normalized, including `0X` hexadecimal prefixes, leading or
trailing decimal points, unary plus, `Infinity`, and `NaN`. Negative
hexadecimal integers are emitted in decimal because YAML would otherwise treat
them as strings.

JSONC and JSON5 comments become YAML comments. JSONL and NDJSON output a YAML
document-start marker before every record. A record may be an object, array, or
scalar; this does not change how ordinary YAML such as `1\n2` is interpreted by
`yamark format`.

String escapes are decoded before YAML emission. Lone UTF-16 surrogate escapes
are rejected because they do not represent Unicode scalar values. All
JSON-family inputs reject nesting deeper than 256 levels. JSON5 also rejects
legacy numeric escapes such as `\1`, invalid escaped identifier characters, and
U+0085 as whitespace. Characters that YAML cannot carry inside a comment are
shown as visible hexadecimal escapes.

Projection does not scan JSON strings or comments for embedded Markdown or
formatter directives, and it does not dispatch to Prettier or another embedded
formatter.

`yamark format` continues to skip JSON-family paths and never rewrites them.
`Yamark: View JSON as YAML` in VS Code and Positron uses the same JSON-to-YAML
projection.

## Markdown

| Construct | Result | Details |
| --- | --- | --- |
| Paragraphs | Formats | Wraps by column, paragraph, sentence, or not at all, according to the active Markdown settings. |
| ATX headings | Formats | Normalizes spacing. Preserves and, when safe, compacts heading attributes. |
| Setext headings | Formats | Converts supported headings to ATX. A following underline takes precedence over heading text that looks like a thematic break. |
| Lists and task lists | Formats | Reflows list paragraphs with container indentation accounted for. Preserves GFM task markers. |
| Blockquotes | Formats when supported | Wraps supported blockquote shapes recursively. |
| Footnote blocks | Formats or preserves | Wraps definitions and formats supported nested blocks by default. Indented setext underlines stay inside the note. A preserve setting keeps definitions byte-for-byte. |
| Reference links | Formats around | Treats reference-style links as atomic wrapping tokens. Preserves reference definitions without relocation. |
| Inline code and math | Preserves contents; formats around | Recognized spans retain authored whitespace and line endings while surrounding prose formats. |
| Nested image links | Formats when safe | Normalizes and wraps simple nested image labels and long destinations. |
| Pandoc citations | Formats around | Protects citation spans such as `[@key]` and `[-@key]` while wrapping. |
| Quarto divs | Formats when supported | Formats supported fenced div bodies recursively. |
| YAML fences | Formats | Formats fenced `yaml` and `yml` blocks as YAML unless locally skipped. |
| Markdown fences | Formats | Formats fenced `markdown` and `md` blocks recursively. |
| [Quarto chunk options](#quarto-chunks) | Formats when safe | Formats leading `#|` YAML options separately from the chunk body, even with `--skip-embedded-formatters`. |
| Source fences | Delegates | Can run embedded formatters for Python, R, JSON, GraphQL, CSS, HTML, JavaScript, TypeScript, and related aliases. |
| [Long Quarto fence openings](#long-headers) | Formats when safe | Moves simple comma-separated options such as `echo=FALSE` to `#| echo: false` lines. |
| Quarto source fences with `#| fmt: skip` | Preserves | Leaves the fenced chunk unchanged when the directive appears anywhere in the initial consecutive `#|` option block. |
| Document Markdown options | Reads | Applies `editor_options.markdown.{wrap,canonical,footnotes,table-widths}` to the body and nested Markdown that follows. |
| GFM pipe tables | Formats | Aligns columns by display width. Sentence wrapping uses [compact tables](reference-options.qmd#table-widths). `table-widths=preserve` retains separator lengths and source row widths in either layout. |
| Pandoc tables | Formats when supported | Fits supported simple, grid, and multiline tables to their contents while preserving column alignment and multiline cell breaks. `table-widths=preserve` retains source widths. |
| Definition lists | Formats when supported | Normalizes marker spacing and wraps definitions. |
| Display math | Preserves | Keeps own-line `$$` display math blocks byte-for-byte. |
| Standalone Hugo shortcodes | Preserves tokens; formats between | Complete `{{< ... >}}` and `{{% ... %}}` tokens retain their bytes, including multiline tokens and quoted arguments. Markdown between tokens formats normally. |
| Raw HTML, TeX, table captions, and line blocks | Preserves | Leaves the construct unchanged when Yamark does not have a safe rewrite. |
| Template spans | Preserves contents; reflows prose | Complete single-line expressions using default or configured delimiters are opaque words in paragraphs and supported prose containers. See [template configuration](reference-config.qmd#template). |

A backtick opener accepts a bare language and an optional attribute block, or an attribute block alone. Yamark preserves the opener and body when additional text follows, because Pandoc reads that form as inline code. Existing MyST `{code-cell} language` fences retain their executable-fence behavior.

Yamark leaves the contents of a fence attribute list unchanged if it contains quotes, a backslash followed by a space or tab, or Unicode whitespace such as a nonbreaking space. In `{.yaml title=a\  .x}`, the first space after `a\` belongs to the title and the second separates the class `.x`. Yamark can still format the YAML body.

Yamark does not match shortcode names or interpret their bodies. A directive inside a recognized token is data. An unterminated token or quote preserves the rest of the Markdown document or fragment. Yamark cannot guarantee that arbitrary Hugo or Jinja templates render the same way after formatting. Use [`fmt: off`](reference-directives.qmd#preserve-content) to leave a template body unchanged.

In YAML fences, Yamark removes trailing ASCII spaces and tabs before formatting the body. Markdown `fmt: skip` and `fmt: off` preserve the original fenced bytes. Standalone YAML files retain trailing spaces in scalar values. The [template opener rule](reference-config.qmd#template) applies only to standalone YAML files.

### Quarto chunks

In `{r}`, `{python}`, `{julia}`, and other Quarto chunks, Yamark formats leading `#|` options as YAML. For example, `#| fig-width: [3,4]` becomes `#| fig-width: [3, 4]`. The options stay in block form even with `--compact`.

The option lines must be consecutive, match the opening fence's indentation, and include a space after `#|`. The first must start with a YAML key such as `#| fig-cap:`. Keys moved from a long opening count as the first options. Yamark leaves the options alone if it cannot identify the language from the resulting opening.

Yamark accepts a single mapping with simple keys (ASCII letters, digits, `-`, `_`, and `.`). Each value must be a scalar or a flat list of scalars on the same line as its key. Yamark preserves the entire option block in these cases.

- A list would exceed `--line-width`, including the prefix, or the options contain nested mappings, tags, or anchors.
- A rewrite would change a scalar such as `"1,000"` or `NULL`, create a `#| fmt: skip` directive, or fail YAML verification.
- The chunk is inside a list, block quote, or footnote, where the final prefix width is unknown.

In top-level R chunks, `--prose-width` can fold long, unquoted captions. Yamark assumes knitr without front matter. When present, the front matter must be one mapping with simple, readable keys and no aliases. A `jupyter` key or an `engine` other than `knitr`, even in a nested mapping, disables folding. Yamark does not read project settings. Jupyter and Markdown chunks keep their option line breaks because moving a value can change how the next line is read.

In R and Python chunks, Yamark preserves blank lines before a leading code comment such as `#| eval: false` or `# | eval: false`. Quarto can drop one initial empty line before reading Jupyter options. If moving options out of the opening could turn a comment into an option, Yamark leaves the opening intact.

Knitr expressions such as `#| echo = FALSE`, other prefixes such as `--|`, and bare `python` examples do not use the YAML option rule. In `{yaml}` and `{yml}` fences, the whole body is YAML and `#|` lines are comments. In Markdown fences, Yamark wraps prose separately from leading `#|` lines and preserves a paragraph that shares a heading underline or list marker with those lines.

#### Compact headers

When the first option immediately follows a comma, as in `{r,echo=FALSE}`, Yamark recognizes only R and Python (including `ipython3`). Other languages may use different markers, such as `//|` in JavaScript.

Yamark preserves the entire chunk for `{yaml,echo=FALSE}` and `{md,echo=FALSE}`, including both fences and trailing spaces. Add a space after the comma to format the body. With just a label, Yamark preserves `{yaml,example}` and can wrap prose in `{md,example}`. The same rules apply to `yml` and `markdown`.

Yamark also preserves compact R and Python chunks in these cases.

- The chunk is inside a list, block quote, or footnote, where the configured code formatter is unavailable.
- The chunk is inside a YAML value marked as Markdown, even when an inline value becomes a block scalar.
- The opening or leading options contain `engine` or a backslash, which can escape part of an option name. For example, `{r,engine="python"}` changes the language.
- The leading options contain `#| fmt: skip`.

#### Long headers

Yamark moves simple options from the opening fence to `#|` lines when the opening exceeds the wrap column. The limit is 72 in `paragraph` and `sentence` modes. With `--wrap none`, Yamark keeps the options in the opening fence but may normalize their spacing.

This applies to YAML and Markdown fences and to languages with a built-in or configured formatter. For a delegated language, the embedded formatter must succeed. If it fails, is missing, or is disabled, the opening stays unchanged.

Yamark can also move options while preserving the body in
`bash`, `sh`, `shell`, `zsh`, `ojs`, `text`,
`console`, `rust`, `toml`, `lua`, `mermaid`, `ini`, `julia`, `sql`, `java`, `c`,
`tex`, `latex`, `output`, `powershell`, and `cmd` fences.

## YAML

| Construct | Result | Details |
| --- | --- | --- |
| Line starting with a [template opener](reference-config.qmd#template) after optional whitespace | Preserves the whole file | Applies to `.yaml` and `.yml` files, including multi-document streams. |
| Block mappings and sequences | Formats | Normalizes indentation and spacing. Does not reorder keys. |
| Flow mappings and sequences | Formats | Normalizes spacing. Expands multiline or over-width collections to block style when safe. |
| Compact collections | Formats when enabled | Collapses eligible block collections to flow style with `--compact`, `[format].compact`, or `fmt: compact`. |
| Scalar folding | Formats when safe | Wraps eligible plain and quoted prose at the active prose width. Rewraps folded blocks when safe. Preserves decoded whitespace and comments. |
| [Plain scalar layout](#plain-scalar-layout) | Keeps line breaks and relative indentation | Applies when the value starts below its key or has a hanging indent, even if it fits on one line. |
| Literal scalars | Preserves by default | Changes a literal scalar only when it is explicitly marked as Markdown or an embedded formatter target. |
| Quoted scalars with hard newlines | Formats when safe | Can emit literal block style when the YAML value stays unchanged. |
| Tags, anchors, or comments on a parent line | Preserves | Keeps the complete entry when moving a scalar up to its key or sequence marker would lose these details. Editable siblings still format. |
| Unsafe plain scalars | Quotes | Quotes scalars whose meaning would change in block or flow context. |
| Quoted strings resembling booleans | Keeps quotes | Preserves quotes around YAML 1.1 boolean spellings such as `"yes"`, `'OFF'`, and `"n"`. Plain `yes` stays plain. |
| Core booleans and nulls | Formats | Normalizes plain values to YAML 1.2 spellings such as `true`, `false`, and `null`. Normalizes explicit core tags when safe. |
| Tags and anchors | Preserves | Preserves custom tags, anchors, aliases, and tag/anchor order. May remove a redundant core collection tag when syntax already implies the type. |
| Punctuation in anchor or alias names | Preserves | Keeps aliases such as `*db#1` unquoted, even with `--compact`. Leaves existing flow collections unchanged if a name contains punctuation, including `-` or `_`. A mapping value that starts with a name containing a colon, as in `host: *db:1`, can cause Yamark to leave the whole file unchanged. |
| Comments and directives | Preserves and reads | Preserves comments around supported nodes. Reads `fmt:` comments as local controls. |
| Duplicate keys | Formats around | Does not validate or reorder duplicate keys. May format their values. |
| UTF-8 BOM and line endings | Preserves | Preserves a UTF-8 BOM and the dominant CRLF or CR line ending. Rejects UTF-16 BOM input. |
| Tab indentation | Preserves or rejects | Preserves tab-indented YAML when no active target requires interpreting it. Rejects targeted formatting that would need to parse the unsupported indentation. |

An apostrophe inside a plain scalar is part of the text. In `{a: Sam's hat, b: Kim's hat}` the comma still separates two fields. In `- api:v1: [a,b]` the first colon belongs to the key and the second separates it from the list.

In `!!str build: [a,b]`, the list can expand below the tagged key. In `!!str : [a,b]`, the key is an empty string. Yamark keeps the space before the colon so it stays separate from the tag. In `build*: &db:1 [a,b]`, the anchor belongs to the list. Yamark keeps this entry intact and can still format neighboring fields.

When a quote or bracket makes a trailing comment hard to identify in plain text, as in `summary: It's sunny # note`, Yamark preserves the entry even with a `!md` or `!markdown` tag. A `# fmt: markdown` directive reports an error for that entry. To format the value as Markdown, quote the value and leave the comment outside the quotes.

Yamark usually turns inline Markdown into a literal block. If the formatted text has only empty lines or starts with an indented line, Yamark uses quotes to preserve the indentation and keep any following comment outside the value. For example, `example: !md "    code"` keeps all four spaces.

Yamark formats front matter, fenced YAML and Quarto chunk options in both inline and block Markdown. Both forms use the same configured formatters for code fences.

Yamark keeps a string quoted when it contains a character that YAML forbids in a block. For example, `"first\n\uFEFFsecond"` keeps U+FEFF escaped. This also applies to Markdown values.

Yamark preserves tagged or anchored block scalars that start on the document marker line, such as `--- !!str |` and `--- &note >-`. Even a `!md` tag leaves the body unchanged. Directives that request Markdown or another embedded formatter report an error for tagged or anchored scalars on this line, including inline values such as `--- &note hello`.

If the scalar body starts without indentation, some YAML readers treat a later `---` as part of the value. Yamark preserves the text until an explicit `...` end marker or the end of the input. Use `...` before `---` to let Yamark format the next document.

In a list item such as `- {a: b}: c`, the mapping `{a: b}` is itself a key.
Yamark leaves the containing YAML document unchanged, even with `--compact`.
An ordinary list item such as `- {a: b, c: d}` still formats normally.

Yamark measures collections at their final indentation. When a list item expands from `- {os: linux, r: devel}`, the `r` key lines up with `os` even with `--indent-width 4`. Empty collections stay `[]` or `{}` because an empty value would mean null. A directive between list items keeps the list in block style so the directive stays next to its target.

If a planned flow collection expansion cannot be written at its final indentation, Yamark leaves that YAML document unchanged. It still reports errors from embedded formatters and formats other documents it can separate in the stream. An empty value such as `empty:` before `---` stays in its own document even when the next document starts with a list.

Ordinary scalars remain plain or quoted when conversion to block style would absorb a following indented comment into the value, including across blank lines. Explicit Markdown targets still format; their block content uses deeper indentation when needed to keep the following comment outside the value.

### Keeping line breaks in plain scalars {#plain-scalar-layout}

To keep a command or a list of names on the lines you chose, start the unquoted value below its key. Even a short value stays there.

```yaml
run:
  docker buildx imagetools create
    --tag "$GHCR_IMAGE:$VERSION"
    "$ECR_IMAGE:$VERSION"
packages:
  data.table
  dplyr
  tibble
```

You can also start the value beside the key and use a **hanging indent**. At least one continuation line must start farther right than the first word of the value. Here, `--tag` starts two columns to the right of `docker`.

```yaml
run: docker buildx imagetools create
       --tag "$GHCR_IMAGE:$VERSION"
       "$ECR_IMAGE:$VERSION"
```

Both commands decode to the same single line. Yamark keeps the breaks and relative indentation even with `--compact`. The whole value can move when Yamark indents the surrounding YAML. A hanging indent also works in a sequence item or at the document root.

Inside `{...}`, Yamark keeps the enclosing flow mapping intact. If you deliberately type an [unmatched opener](#layout-repair) to collapse a collection, Yamark can move a single-line value up beside its key.

For prose, start the text beside the key and keep continuation lines at or to the left of the first word. A blank line inside a plain scalar represents a newline in the value, so Yamark keeps it even with an explicit `!!str` tag.

You can also use `>-` with evenly indented lines to let Yamark rewrap the text at [`--prose-width`](reference-options.qmd#yaml-settings). In a folded block, extra indentation can turn line breaks into newlines in the value.

Explicit [Markdown targets](reference-directives.qmd#markdown-targets-and-settings) still use Markdown formatting.

### JSON Lines (JSONL) as YAML streams

Path-aware formatting recognizes a `.yaml` or `.yml` stream made of two or more
unmarked, one-line YAML flow-mapping roots, one per physical line with no
separate trivia lines. It inserts the `---` document-start marker before every
record, including the first.

JSON objects are the common case, but the trigger is based on YAML shape and is
not restricted to strict JSON objects.

Normal `--line-width` rules still determine whether each record and its nested
collections stay in flow style or expand to block style. A single flow-mapping
root or a stream containing any non-flow-mapping root follows the normal YAML
path instead.

See the generated [JSON Lines example](examples.qmd#json-lines-as-a-yaml-stream).

## Python and R source files

| Construct | Result | Details |
| --- | --- | --- |
| Consecutive own-line `#|` comments | Formats | Parses the comment body as YAML and emits it with the original hashpipe prefix. |
| Marked Markdown comments and strings | Formats | Formats supported own-line comment blocks and supported multiline string literals, accounting for their prefix or indentation. |
| Marked external source strings | Delegates | Sends a supported multiline string literal to the named built-in or configured formatter and re-indents the result. |
| Surrounding Python or R | Preserves | Does not format source outside recognized or explicitly marked targets. |

Every non-empty line in a comment target must use the same comment prefix;
empty comment lines may omit its trailing space. Python string targets use
triple quotes with no prefix, or an `r`, `f`, `rf`, or `fr` prefix; the closing
delimiter must be on a later line. R targets use a multiline standard or raw
string. Markdown formatting rejects backslashes in non-raw Python and R strings
because rewriting them could change the host-language value.

The generated [hashpipe YAML example](examples.qmd#hashpipe-yaml-in-source-files)
shows the automatic source-file transformation.

## Embedded formatter dispatch

External formatters run only for explicit targets or recognized Markdown fence
languages. Built-in aliases include `ruff`, `air`, `mdformat`, and the
`prettier` family.

For an explicitly targeted YAML literal block, Yamark removes the YAML indentation before running the formatter. It restores the original YAML indentation around the returned code, including any nested statements.

| Target name or fence language | Built-in formatter |
| --- | --- |
| `python`, `ruff` | Ruff |
| `r`, `air` | Air |
| `mdformat` | mdformat |
| `json`, `prettier-json` | Prettier with a `.json` path |
| `jsonc`, `prettier-jsonc` | Prettier with a `.jsonc` path |
| `json5`, `prettier-json5` | Prettier with a `.json5` path |
| `graphql`, `gql`, `graphqls`, `prettier-graphql` | Prettier with a `.graphql` path |
| `css`, `prettier-css` | Prettier with a `.css` path |
| `scss`, `prettier-scss` | Prettier with a `.scss` path |
| `less`, `prettier-less` | Prettier with a `.less` path |
| `postcss`, `pcss`, `prettier-postcss` | Prettier with a `.pcss` path |
| `html`, `prettier-html` | Prettier with a `.html` path |
| `js`, `javascript`, `prettier-js` | Prettier with a `.js` path |
| `jsx`, `prettier-jsx` | Prettier with a `.jsx` path |
| `ts`, `typescript`, `prettier-ts` | Prettier with a `.ts` path |
| `tsx`, `prettier-tsx` | Prettier with a `.tsx` path |

Markdown fences named `markdown` or `md` are formatted recursively instead of
using mdformat. An [`[embedded.<name>]`](reference-config.qmd#embedded) entry
replaces the built-in mapping for that exact name.

The default aliases are optional. A configured formatter is also optional when
its command's first argv item is exactly `ruff`, `air`, `mdformat`, or
`prettier`. A missing executable or nonzero exit preserves the target for
either kind. Yamark reports the reason as a note only with `--diagnostics`.

A successful process that writes to stderr is an error. Any other configured
formatter is strict: a missing executable or nonzero exit is an error. These
formatter errors happen before Yamark writes the formatted file. See the
[`[embedded]` schema](reference-config.qmd#embedded) and
[`--skip-embedded-formatters`](reference-options.qmd#execution-controls).

## Layout repair

Yamark recognizes two narrow layout cues. Only the unmatched opener is a repair
for ill-formed input:

- An unmatched `[` or `{` where a block sequence or mapping begins as a mapping
  value or sequence item asks Yamark to collapse that one collection to flow
  style.
- A physical newline inside a complete flow collection is valid multiline YAML.
  It asks Yamark to expand that collection to block style. Compact mode
  suppresses this multiline intent.

The opener may be on the value line or on the following line after an empty
mapping value header. Adjacent forms such as `tags:[` and `tags:{` are not
layout hints.

When the requested flow form fits the available `--line-width`, Yamark removes
the unmatched opener and emits the collection in flow style. Otherwise it
preserves the hinted collection as typed. It does not fail solely because the
requested flow form is too wide, and surrounding YAML may still be formatted.
The [layout examples](examples.qmd#collapse-to-flow-by-typing-a-bracket) show
each accepted gesture before and after formatting.

## Failure behavior

Yamark is a formatter, not a general validator. It formats supported regions
and leaves unsupported regions unchanged when they are not explicitly
targeted and it has no safe rewrite.

Yamark parses YAML before formatting. For Markdown and Markdown-valued YAML
scalars, it emits only transformations supported by its parser. An embedded
formatter can change only a recognized fence or an explicitly marked source or
YAML target.

An explicit directive instead requires a supported target. A missing or
unsupported target or an unknown formatter name is an error for that file.
Formatter execution follows the optional and strict failure rules above.

Input-decoding, parsing, formatting, file-read, and external-formatter errors
happen before Yamark writes that file, so these errors leave its original
content unchanged. A write error is reported, but writes are direct rather than
atomic; Yamark does not promise rollback after a write begins.

A multi-file write run is not transactional. Other files can be written even
when one input fails.
