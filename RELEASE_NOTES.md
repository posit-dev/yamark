<!-- Draft notes for the next release here as user-facing changes land. See RELEASE.md. -->

With `--wrap sentence` or `--wrap sentence:<n>`, Yamark now keeps the column proportions in a pipe table's separator row while removing extra padding from header and body cells.

With `--compact`, Yamark now uses the final indentation of a YAML list to decide whether a flat mapping fits on one line. Reindenting a build matrix can now compact a row on the first pass or leave it in block style when it no longer fits.

Set `skip_embedded_formatters = true` under `[format]` in `yamark.toml` to skip external formatters for the project. Yamark still formats Markdown and YAML, including front matter and Quarto chunk options.

Yamark now keeps line breaks and relative indentation in plain YAML scalars that start below their key or have a hanging indent. Even a short command stays below its key. Use `>-` with evenly indented lines for prose you want Yamark to rewrap.

When a YAML list expands to block style, Yamark now removes unnecessary quotes around simple commands such as `echo ${PORT:-123}` on the first pass. Lists that stay in brackets keep their existing quoting rules.

Yamark no longer mistakes a colon in a YAML list item's trailing comment for a mapping separator. With `--compact`, `- example.com # TODO: edit` stays a string with a comment.

Yamark now keeps the original YAML document when a list item starts with a mapping used as a key, as in `- {a: b}: c`. Previously, formatting could turn `b}: c` into a string and lose the key.

Yamark now keeps YAML aliases such as `*O'Brien` and `*db#1` as references when formatting block values or compacting a list. Existing flow collections with punctuation in an anchor or alias name keep their original layout.
