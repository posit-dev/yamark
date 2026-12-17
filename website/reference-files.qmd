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
| Quarto divs | Formats when supported | Formats supported fenced div bodies recursively. Skipping a div also skips directives inside it. |
| YAML fences | Formats | Formats fenced `yaml` and `yml` blocks as YAML unless locally skipped. |
| Markdown fences | Formats | Formats fenced `markdown` and `md` blocks recursively. |
| Quarto chunk options | Formats when safe | Formats leading `#|` YAML options separately from the chunk body, even with `--skip-embedded-formatters`. |
| Source fences | Delegates | Can run embedded formatters for Python, R, JSON, GraphQL, CSS, HTML, JavaScript, TypeScript, and related aliases. |
| Long Quarto fence openings | Formats when safe | Promotes simple comma-separated options such as `echo=FALSE` to `#| echo: false` lines for a supported fence when wrapping is not `none` and the opening exceeds the configured column, or 72 in `paragraph` and `sentence` modes. For a delegated language, the embedded formatter must succeed; a missing, failed, or disabled formatter preserves the original opening. |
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

In a Quarto chunk such as `{r}`, `{python}`, `{julia}`, or `{md}`, Yamark formats
consecutive `#|` lines at the start of the chunk as YAML. Each line must match
the opening fence's indentation and include a space after `#|`. The first line
must start with a YAML key such as `#| fig-cap:`. Keys promoted from a long
fence opening count as the first options. If Yamark cannot identify the
chunk language from the opening it emits, it leaves the options alone.

In R and Python fences, Yamark keeps the original blank lines before a
leading code comment such as `#| eval: false` or `# | eval: false`.
Quarto can drop one initial empty line before reading Jupyter cell
options. When adding option lines above the comment could change
how Quarto reads it, Yamark keeps the options in the opening.

When the first option immediately follows the comma, as in `{r,echo=FALSE}`, Yamark formats compact R, Python (including `ipython3`), and Markdown chunks. Other languages can use different option markers, such as `//|` in JavaScript. Yamark leaves those compact chunks unchanged.

Yamark also preserves compact R, Python, and Markdown chunks in these cases.

- The chunk is in a list, block quote or footnote. For example, in a block quote, use `{md, echo=FALSE}` with a space after the comma to wrap the prose.
- The chunk is in a YAML value marked as Markdown, even when an inline
  value becomes a block scalar.
- The opening or leading option lines contain `engine` or a backslash,
  which can escape part of an option name. A different engine can
  change the language, as in `{r,engine="python"}`.
- A leading option line contains `#| fmt: skip`.

Yamark formats a single block mapping with simple keys (ASCII letters,
digits, `-`, `_`, and `.`). Each key and its value must share one line.
Values may be scalars or flat lists of scalars. For example,
`#| fig-width: [3,4]` becomes `#| fig-width: [3, 4]`. If a list would
expand onto multiple lines at `--line-width`, including the prefix, Yamark
keeps the entire option block as written. The same applies to nested
mappings, tags, anchors, and values written below their keys. Yamark
also rejects a rewrite that would create a `#| fmt: skip` directive,
including when folding a caption.

Yamark keeps the options in block form even with `--compact`. It preserves
the line breaks in Jupyter and Markdown chunks because moving a value can
change how Quarto reads the options or how Markdown reads the next line.
Inside lists, block quotes, and footnotes, Yamark preserves the option
lines as written. It formats the content of these containers separately
from the prefixes that count toward their final width.

Yamark uses `--prose-width` to fold long, unquoted captions in top-level R
chunks. It assumes knitr when there is no front matter. If present, the
front matter must be a single mapping with simple, readable keys and no
aliases. A `jupyter` key or any `engine` setting other than `knitr`, even in
a nested mapping, disables folding. Yamark does not read project settings.
In other chunks, it avoids folding captions because conversion to a
notebook can insert newlines into the value.

Apart from folding plain prose, Yamark preserves scalar spelling. It keeps
the original options if a rewrite would change a token such as `"1,000"`
or `NULL`, or if it cannot verify the YAML.
It leaves knitr expressions such as `#| echo = FALSE` alone. Other comment
prefixes such as `--|` and ordinary code examples such as a bare `python`
fence do not use this rule. In `{yaml}` and `{yml}` fences, the entire body
is YAML and `#|` lines are comments.

In a `markdown` or `md` fence, Yamark wraps plain prose separately from any
leading `#|` lines. If a heading underline or list marker shares that paragraph
with the options, Yamark preserves the body of the paragraph.

Yamark removes trailing ASCII spaces and tabs from YAML fences before formatting the body. The [template opener rule](reference-config.qmd#template) applies only to standalone YAML files. A line starting with a template opener inside a fence still allows Yamark to format surrounding YAML. Standalone YAML preserves trailing spaces that belong to scalar values. Markdown `fmt: skip` and `fmt: off` controls retain the original fenced bytes.

Yamark leaves compact YAML chunks such as `{yaml,echo=FALSE}`, `{yml,echo=FALSE}`, and `{yaml,example}` unchanged, including both fences, any `#|` lines and trailing spaces. Use a space after the comma, as in `{yaml, echo=FALSE}`, to format the body.

For compact Markdown chunks such as `{md,echo=FALSE}` and `{markdown,echo=FALSE}`, Yamark formats simple paragraphs, supported leading `#|` options and plain `yaml` or `yml` fences. It keeps the opening as written. This applies to chunks in the document and inside Quarto divs. With `--wrap 24`, Yamark wraps `Some ***important*** information` before `information`. In a nested YAML fence it formats `tags: [a,b]` as `tags: [a, b]`.

Each word in the prose must contain a letter or number. It can also include sentence punctuation, quotes, parentheses, hyphens, dashes and emphasis markers. A word that could start a list or table caption, such as `1.` or `Table:`, leaves the whole chunk unchanged. Wrapping could otherwise put that word at the start of a line.

Yamark also preserves the whole chunk for other Markdown syntax, including links, inline code, raw HTML, lists, tables, headings, horizontal rules, directives, spaced `# |` option lines and other nested fences. For example, in `See [the guide](guide.md)`, the brackets keep the chunk intact.

For Quarto header promotion, a supported fence is a YAML or Markdown fence, a
language with a built-in or configured formatter, or one of the opaque
languages Yamark preserves safely: `bash`, `sh`, `shell`, `zsh`, `ojs`, `text`,
`console`, `rust`, `toml`, `lua`, `mermaid`, `ini`, `julia`, `sql`, `java`, `c`,
`tex`, `latex`, `output`, `powershell`, and `cmd`.

## YAML

| Construct | Result | Details |
| --- | --- | --- |
| Line starting with a [template opener](reference-config.qmd#template) after optional whitespace | Preserves the whole file | Applies to `.yaml` and `.yml` files, including multi-document streams. |
| Block mappings and sequences | Formats | Normalizes indentation and spacing. Does not reorder keys. |
| Flow mappings and sequences | Formats | Normalizes spacing. Expands multiline or over-width collections to block style when safe. |
| Compact collections | Formats when enabled | Collapses eligible block collections to flow style with `--compact`, `[format].compact`, or `fmt: compact`. |
| Scalar folding | Formats when safe | Can emit and rewrap folded prose scalars at the active prose width, including prose already split across plain or quoted continuation lines. Preserves decoded whitespace and comments. |
| Literal scalars | Preserves by default | Changes a literal scalar only when it is explicitly marked as Markdown or an embedded formatter target. |
| Quoted scalars with hard newlines | Formats when safe | Can emit literal block style when the YAML value stays unchanged. |
| Scalars below a mapping key or sequence marker | Formats when safe | Retains the complete entry when preserving a value. Ordinary scalar entries with parent tags, anchors, or comments retain their layout; editable siblings still format. |
| Unsafe plain scalars | Quotes | Quotes scalars whose meaning would change in block or flow context. |
| Quoted strings resembling booleans | Keeps quotes | Preserves quotes around YAML 1.1 boolean spellings such as `"yes"`, `'OFF'`, and `"n"`. Plain `yes` stays plain. |
| Core booleans and nulls | Formats | Normalizes plain values to YAML 1.2 spellings such as `true`, `false`, and `null`. Normalizes explicit core tags when safe. |
| Tags and anchors | Preserves | Preserves custom tags, anchors, aliases, and tag/anchor order. May remove a redundant core collection tag when syntax already implies the type. |
| Comments and directives | Preserves and reads | Preserves comments around supported nodes. Reads `fmt:` comments as local controls. |
| Duplicate keys | Formats around | Does not validate or reorder duplicate keys. May format their values. |
| UTF-8 BOM and line endings | Preserves | Preserves a UTF-8 BOM and the dominant CRLF or CR line ending. Rejects UTF-16 BOM input. |
| Tab indentation | Preserves or rejects | Preserves tab-indented YAML when no active target requires interpreting it. Rejects targeted formatting that would need to parse the unsupported indentation. |

Yamark preserves tagged or anchored block scalars that start on the document marker line, such as `--- !!str |` and `--- &note >-`. Even a `!md` tag leaves the body unchanged. Directives that request Markdown or another embedded formatter report an error for tagged or anchored scalars on this line, including inline values such as `--- &note hello`.

If the scalar body starts without indentation, some YAML readers treat a later `---` as part of the value. Yamark preserves the text until an explicit `...` end marker or the end of the input. Use `...` before `---` to let Yamark format the next document.

If a planned flow collection expansion cannot be written at its final
indentation, Yamark leaves that YAML document unchanged. It still reports
errors from embedded formatters and formats other documents it can separate
in the stream. If Yamark parses adjacent documents as one unit, it preserves
both. This can happen when an empty value such as `empty:` precedes `---`
and the next document starts with a list.

Ordinary scalars remain plain or quoted when conversion to block style would absorb a following indented comment into the value, including across blank lines. Explicit Markdown targets still format; their block content uses deeper indentation when needed to keep the following comment outside the value.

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
