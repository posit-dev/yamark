# Yamark for VS Code and Positron

The extension sends the current editor buffer to `yamark format --stdin-file-path <file>` for formatting or `yamark to-yaml --stdin-file-path <file>` for a read-only YAML view of JSON data. It works in VS Code, Positron, and compatible forks.

## Install

The extension is not yet published to an extension marketplace. Install the Yamark command from PyPI:

```sh
uv tool install yamark
```

Then install the extension from a checkout without bundling another binary:

```sh
cd editors/vscode
YAMARK_BUNDLE=0 npm run install:local
```

For Positron, use `YAMARK_BUNDLE=0 npm run install:positron`. Reload the editor after installation. The extension runs `yamark` from `PATH` by default.

To use another executable, set:

```json
{
  "yamark.executable": "/path/to/yamark"
}
```

## Bundled development build

For extension development, build and install a VSIX with the current local Yamark binary bundled. This requires Rust 1.98.1 or newer.

```sh
npm run install:local
```

Use `npm run install:positron` for Positron. Then enable the bundled executable:

```json
{
  "yamark.useBundledExecutable": true
}
```

Use `CODE_BIN` for a custom Positron path or another VS Code-compatible fork:

```sh
CODE_BIN=/path/to/positron npm run install:local
CODE_BIN=codium npm run install:local
CODE_BIN=cursor npm run install:local
```

To build the VSIX without installing it, run `npm run build:dev`. Without a command-line launcher, use `Extensions: Install from VSIX...` and select `target/vscode/yamark-dev.vsix`.

The development package builds and bundles `target/release/yamark` by default. Use `YAMARK_PROFILE=debug` to bundle the debug build, or `YAMARK_BUNDLE=0` to build the extension without copying a binary.

## File extensions

In `Preferences: Open User Settings (JSON)`, set `yamark.enabledFileExtensions` to the extensions you want to format. The defaults are `.md`, `.qmd`, `.yaml`, and `.yml`. The [example settings](#common-setup) also enable R Markdown, R, and Python.

For R and Python, Yamark formats `#|` hashpipe YAML comment blocks and explicitly marked targets. It preserves the surrounding source code. Use [directives](https://posit-dev.github.io/yamark/directives.html) to mark comments or strings as Markdown or to select an embedded formatter for a string. To format the whole file, [chain a second formatter](#composing-with-native-formatters).

## Excluding files

`yamark.enabledFileExtensions` selects by extension. To have Yamark skip individual files or directories during Format Document and format-on-save, list them in `yamark.toml`:

```toml
[format]
exclude = ["slides/", "NEWS.md"]
```

Yamark also respects `include` and the [default exclusions](https://posit-dev.github.io/yamark/reference-config.html#excluded-files). It returns an excluded file unchanged. A configured next formatter still runs. `Yamark: Format Selection as Markdown` applies the same rules to the virtual path `<file>.md`.

## Yamark config for embedded formatters

`yamark.toml` can configure the formatter used for an explicit embedded target. Embedded formatter entries use `[embedded.<name>]` with a `formatter = ...` value:

```toml
[embedded.python]
formatter = "ruff"

[embedded.r]
formatter = "air"

[embedded.custom]
formatter = { command = ["tool", "--stdin-file-path", "{path}"], path_suffix = ".ext" }
```

## Format and save behavior

Set `editor.defaultFormatter` to `yamark.yamark` for each language you want Yamark to handle. Run `Format Document` manually or enable `editor.formatOnSave` globally or per language.

## Format selection as Markdown

Select text and run `Yamark: Format Selection as Markdown` from the Command Palette. This formats only the selection and skips any follow-up formatter. With an empty selection, the status bar shows `Yamark: no text selected.`

## Read-only formatted previews

Right-click a file in the Explorer or its editor tab. Both previews include unsaved edits and leave the source unchanged. They ignore `yamark.enabledFileExtensions`.

- `Yamark: Preview Format Document` runs the same stages as Format Document, including the configured next formatter, for Markdown, R Markdown, Quarto, YAML, Python, and R.
- `Yamark: View JSON as YAML` runs only `yamark to-yaml`. It converts JSONC and JSON5 comments to YAML comments and shows each JSONL or NDJSON record as a separate YAML document. JSON-family files remain excluded from Format Document and format-on-save.

JSONL and NDJSON previews follow the file on disk as records are appended. If a record is incomplete, the preview keeps its last successful output until the file changes again. Run the command again to refresh other previews.

## Composing with native formatters

Embedded target formatting and whole-document chaining have different scopes. An embedded formatter receives only its target inside a document. `yamark.nextFormatterExecutable` instead receives Yamark's full document output, so it can format the surrounding Python or R source afterward.

The extension can run one stdin/stdout executable after Yamark. It runs the executable directly so it can return one combined edit on save.

Set `yamark.nextFormatterExecutable` to an array with the executable first and each argument in its own element. The extension runs it without a shell. Omit this setting to run Yamark alone, or set `yamark.runNextFormatter` to `false` to disable a configured formatter.

The extension expands these placeholders in each argument before it starts the process.

| Placeholder                   | Expands To                                                                         |
| ----------------------------- | ---------------------------------------------------------------------------------- |
| `${file}`                     | Absolute path to the document being formatted.                                     |
| `${fileDirname}`              | Absolute directory path containing the document.                                   |
| `${exe}`                      | `.exe` on Windows, empty string on other platforms.                                |
| `${extension:publisher.name}` | Install path for a VS Code extension, for example `${extension:posit.air-vscode}`. |

### Common setup

This `settings.json` runs Yamark on save, followed by Air for R and Ruff for Python. The other languages use Yamark alone.

```json
{
  "yamark.useBundledExecutable": false,
  "yamark.enabledFileExtensions": [
    ".md",
    ".qmd",
    ".yaml",
    ".yml",
    ".rmd",
    ".r",
    ".py"
  ],

  "[markdown]": {
    "editor.defaultFormatter": "yamark.yamark",
    "editor.formatOnSave": true
  },
  "[yaml]": {
    "editor.defaultFormatter": "yamark.yamark",
    "editor.formatOnSave": true
  },
  "[quarto]": {
    "editor.defaultFormatter": "yamark.yamark",
    "editor.formatOnSave": true,
    "editor.insertSpaces": true,
    "editor.tabSize": 2
  },
  "[rmd]": {
    "editor.defaultFormatter": "yamark.yamark",
    "editor.formatOnSave": true,
    "editor.insertSpaces": true,
    "editor.tabSize": 2
  },
  "[r]": {
    "editor.defaultFormatter": "yamark.yamark",
    "editor.formatOnSave": true,
    "editor.insertSpaces": true,
    "editor.tabSize": 2,
    "yamark.nextFormatterExecutable": [
      "${extension:posit.air-vscode}/bundled/bin/air${exe}",
      "format",
      "--stdin-file-path",
      "${file}"
    ]
  },
  "[python]": {
    "editor.defaultFormatter": "yamark.yamark",
    "editor.formatOnSave": true,
    "yamark.nextFormatterExecutable": [
      "${extension:charliermarsh.ruff}/bundled/libs/bin/ruff${exe}",
      "format",
      "--stdin-filename",
      "${file}",
      "-"
    ]
  }
}
```

The Quarto extension does not expose a stdin/stdout formatter, so the Quarto and R Markdown blocks run Yamark alone.

The common R Markdown language id is `rmd`. If VS Code shows a different language id in the status bar for `.Rmd` files, replace `[rmd]` with that id.

## Inspecting logs

Yamark writes a structured trace of each format-on-save run to its own output channel. Open it with `View → Output → Yamark`, or run `Yamark: Show Log` from the command palette.

Each format or preview operation has one correlation id. Formatting and Preview Format Document logs record the active document, Yamark arguments, optional follow-up formatter, whether text changed, and any error. View JSON as YAML logs record the source document, `to-yaml` arguments, output size, and any error.

## Extra Yamark arguments

Pass formatter options through `yamark.extraArguments`:

```json
{
  "yamark.extraArguments": ["--wrap", "sentence"]
}
```

The extension inserts these arguments after `yamark format` and before `--stdin-file-path <file>`. They also apply to Preview Format Document.
