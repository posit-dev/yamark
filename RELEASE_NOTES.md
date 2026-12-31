<!-- Draft notes for the next release here as user-facing changes land. See RELEASE.md. -->

Yamark now preserves escaped and nonbreaking spaces in Markdown code fence attributes. In `{.yaml title=a\  .x}`, the title keeps its trailing space and `.x` remains a separate class.

In YAML, a later formatting option can now override a file-wide setting. After `# fmt: wrap=sentence scope=file`, use `# fmt: wrap=none scope=next` to leave one Markdown value unwrapped. The same ordering applies to compaction and abbreviation corrections. No later directive can undo `# fmt: skip file`.

`# fmt: on` now resumes formatting between YAML keys even when `# fmt: off` appears before the first key. This also works in nested mappings and list items.

With `--wrap sentence` or `--wrap sentence:<n>`, Yamark now keeps the column proportions in a pipe table's separator row while removing extra padding from header and body cells.

Yamark now uses the final indentation to decide whether a YAML collection fits on one line, including with `--compact`. When a build matrix row expands, its keys line up with the first key after the dash at any indent width. Empty lists and mappings stay `[]` and `{}`.

Set `skip_embedded_formatters = true` under `[format]` in `yamark.toml` to skip external formatters for the project. Yamark still formats Markdown and YAML, including front matter and Quarto chunk options.

Yamark now keeps line breaks and relative indentation in plain YAML scalars that start below their key or have a hanging indent. Even a short command stays below its key. Use `>-` with evenly indented lines for prose you want Yamark to rewrap.

Yamark now accepts `# fmt: table` and `# fmt: compact table` on a list item's key, as in `- rows: # fmt: table`. A same-line table directive can no longer affect a later list. Yamark reports a missing target if the key has no sequence.

When a YAML list or mapping expands to block style, Yamark now applies block quoting rules on the first pass. Simple commands such as `echo ${PORT:-123}` can lose their quotes as soon as they leave the brackets. It also keeps following blank lines and comments outside multiline strings.

Yamark no longer mistakes a colon in a YAML list item's trailing comment for a mapping separator. With `--compact`, `- example.com # TODO: edit` stays a string with a comment.

Yamark now keeps the original YAML document when a list item starts with a mapping used as a key, as in `- {a: b}: c`. Previously, formatting could turn `b}: c` into a string and lose the key. After an explicit value indicator, as in `: {a: b}: c`, Yamark can move the mapping to the next line and keep `{a: b}` as the key.

Yamark keeps empty YAML block keys such as `? |-` and `? >-` aligned with their value indicators. Previously, extra indentation could append the key to the preceding value.

Yamark now keeps YAML aliases such as `*O'Brien` and `*db#1` as references when formatting block values or compacting a list. Existing flow collections with punctuation in an anchor or alias name keep their original layout.

Apostrophes in plain YAML text no longer hide the next field. For example, `{a: Sam's hat, b: Kim's hat}` keeps both fields. Names such as `"Sam's"` can lose their quotes inside brackets on the first pass. Keys such as `D'Angelo` and `api:v1` stay keys after a list dash.

Yamark can expand a YAML list below a tagged key such as `!!str build` and compact mappings with explicit tagged keys. It can format neighboring fields even when a collection has an anchor such as `&db:1`.

Yamark keeps a YAML list together across formatting directives and moves explicit keys with the other fields in a list item. With `--compact`, a nested key such as `? ? token` stays a mapping. Tabs between list entries no longer delay expansion until a second pass.

Yamark formats shorthand pairs inside brackets with the same spacing and quoting as pairs inside braces. For example, `["os":"linux"]` becomes `[os: linux]`. Extra spaces inside a pair no longer cause a list to expand on one pass and compact on the next.

Yamark now recognizes explicit YAML keys after a list dash. Moving a list such as `: - ? target` below the colon no longer causes `--verify` to report a changed value. Yamark keeps the file unchanged when the key is itself a block mapping (`- ? earth: blue`) or a block scalar on the same line as an explicit value indicator (`: - ? |-`).

Empty YAML values marked as Markdown keep their comments when rendered as `""`. A directive after an empty entry applies to the following target. Markdown blocks leave blank lines empty on the first pass. An indented example such as `!md "    code"` keeps its quotes so the four spaces remain part of the text. Embedded code keeps the indentation returned by its formatter.

When inline Markdown in YAML becomes a block, Yamark now formats Quarto chunk options and runs configured code formatters on the first pass. A YAML `fmt: skip` directive on a mapping or list also skips the Markdown inside it.

Yamark keeps YAML strings quoted when a block would expose an escaped character such as `\uFEFF`. Rewrapping folded text preserves spaces beyond the block's indentation on trailing blank lines.
