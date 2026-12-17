# Yamark

Yamark is a fast formatter for YAML and Markdown. It formats whole files and embedded content, keeping source readable and changes easy to review. Regions without a supported rewrite stay unchanged.

For supported embedded code, Yamark can also call Ruff, Air, Prettier, or another configured formatter.

See the [documentation](https://posit-dev.github.io/yamark/) for examples, configuration, editor integrations, and the full syntax reference.

## Install

With [uv](https://docs.astral.sh/uv/), preview changes without installing Yamark or writing files.

```sh
uvx yamark format --diff config.yaml docs/
```

To install the `yamark` command from [PyPI](https://pypi.org/project/yamark/), run `uv tool install yamark`.

## Usage

| Task                                  | Command                                                     |
| ------------------------------------- | ----------------------------------------------------------- |
| Format files and directories in place | `yamark format config.yaml docs/`                           |
| Format the current directory          | `yamark format .`                                           |
| Format only `.md` files               | `yamark format -g '*.md' .`                                 |
| Check formatting in CI                | `yamark format --check .`                                   |
| Preview changes                       | `yamark format --diff docs/`                                |
| Format stdin                          | `yamark format --stdin-file-path config.yaml < config.yaml` |
| Convert JSON5 to YAML                 | `yamark to-yaml --stdin-file-path data.json5 < data.json5`  |

Directory walks include hidden paths, respect ignore files, and skip common dependency directories and generated Quarto and pkgdown output by default. Set [`include` and `exclude`](https://posit-dev.github.io/yamark/reference-config.html#excluded-files) in `yamark.toml` to choose files for the project. Use [directives](https://posit-dev.github.io/yamark/reference-directives.html#preserve-content) to leave part of a file unchanged.

## Integrations

In VS Code or Positron, [install the Yamark extension](https://posit-dev.github.io/yamark/editors.html#install) and enable [format on save](https://posit-dev.github.io/yamark/editors.html#format-on-save). To format staged files when you commit, install the [`yamark-format` pre-commit hook](https://posit-dev.github.io/yamark/usage.html#pre-commit).

## Development

Building from source requires Rust 1.98.1 or newer.

```sh
cargo build --bin yamark
cargo install --path .
uvx maturin build --release
```

See [Development](https://github.com/posit-dev/yamark/blob/main/docs/DEVELOPMENT.md) for prerequisites and focused checks. Run `scripts/check.sh` for the complete suite, including `cargo test`, `uv run external-tests/run.py`, and `npm test` in `editors/vscode`.

See the [contributor guide](https://github.com/posit-dev/yamark/blob/main/AGENTS.md), [architecture](https://github.com/posit-dev/yamark/blob/main/docs/ARCHITECTURE.md), [test index](https://github.com/posit-dev/yamark/blob/main/tests/README.md), and [release guide](https://github.com/posit-dev/yamark/blob/main/RELEASE.md).
