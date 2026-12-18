<!-- Draft notes for the next release here as user-facing changes land. See RELEASE.md. -->

With `--wrap sentence` or `--wrap sentence:<n>`, Yamark now keeps the column proportions in a pipe table's separator row while removing extra padding from header and body cells.

Set `skip_embedded_formatters = true` under `[format]` in `yamark.toml` to skip external formatters for the project. Yamark still formats Markdown and YAML, including front matter and Quarto chunk options.
