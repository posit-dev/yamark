# CLI case files

Each `.case` file runs the compiled `yamark` binary with `NO_COLOR=1`. The format is:

```text
-- args
format --stdin-file-path input.md --wrap none
-- stdin
input text
-- stdout
expected stdout
-- stderr
expected stderr
-- status
0
```

When output varies by platform or build profile, use `-- stdout-template` or `-- stderr-template` to record a JSON array of lines. Each quoted line preserves its trailing spaces and ends with a newline. Within these sections, `{{exe}}` stands for the Yamark binary's basename, `{{sep}}` for the native path separator, and a `{{debug-only}}` prefix includes the line only in builds with debug assertions. Ordinary `-- stdout` and `-- stderr` treat these markers literally.

The test harness intentionally avoids calling library internals. This keeps the public CLI contract readable and prevents implementation details from becoming part of the test API.

An optional `-- env` section supplies a JSON object of environment variables for the recorded command. The fixture setup uses the caller's environment.

Feature-specific Markdown decision transcripts live in `cases/format-trace/` and are run by `cargo test --features format-trace --test format_trace`. They use the same exact invocation/input/output/status sections; keeping them separate lets the ordinary transcript suite run without feature-dependent output. They check that retained preservation and unavailable layout plans are reported as skipped, including when the node has a nominal formatting emit variant.

For the Git process filter, `-- stdin-packets` and `-- stdout-packets` record an exact stream of Git packet lines as a JSON array. Custom commands in a case can invoke the binary under test with `"$YAMARK_CASE_BIN"`. Each string is one packet payload, including any trailing newline. A `null` is a flush packet.

## Running selected cases

Run the complete transcript suite with `cargo test --test cli_cases`. To run one case or a related group, set `YAMARK_CASE` for that command:

```sh
YAMARK_CASE=yaml_multiline_parent_properties.case cargo test --test cli_cases -- --nocapture
YAMARK_CASE=yaml_multiline_ cargo test --test cli_cases -- --nocapture
```

The filter is a case-sensitive, literal substring of the `.case` filename, including its extension. It does not match the checkout path and does not interpret globs or regular expressions. Matches run in filename order. A nonempty filter that matches no cases fails, so a typo cannot report a successful empty run. Unset or empty `YAMARK_CASE` runs every case. Platform-specific cases keep their usual platform restrictions.

In PowerShell, set `$env:YAMARK_CASE = 'yaml_multiline_'`, run `cargo test --test cli_cases -- --nocapture`, then clear it with `Remove-Item Env:YAMARK_CASE`. Keep the filter unset when running the complete validation gate. `--nocapture` shows how many transcripts were selected; Cargo's test-name filter alone cannot select an individual transcript because they share one test function.

## Coverage

The `yaml_multiline_plain_prose` and `yaml_multiline_quoted_prose` transcripts cover wrapping existing scalar continuation lines and formatting sibling collections while preserving comments. `yaml_multiline_scalar_comments` keeps trailing comments outside scalar values, `yaml_multiline_tagged_plain` checks decoding before explicit string-tag normalization, and `yaml_multiline_root_trivia` retains comments and document markers on root block scalars. `external-tests/cli/test_yaml_multiline_prose.py` checks independent YAML 1.2 value equality and second-pass byte idempotence across scalar positions, line endings, quotes, escapes, blank lines, and repeated spaces.

`yaml_multiline_template_indent` keeps preserved template scalars aligned with their siblings, and `yaml_multiline_indented_root` checks literal conversion relative to the emitted root header. The external YAML tests cover source indentation, configured widths, nested mappings and sequences, template delimiters, skip directives, and independent value and idempotence checks.

`yaml_late_template_policy` and `markdown_late_yaml_template_policy` apply file-scoped template delimiters after YAML has already been parsed, directly and inside a Markdown fence. They preserve template bytes, quotes, and parent headers while editable siblings still format. Templated Markdown scalars follow the same preservation policy as an early directive; other explicit Markdown targets still receive late canonicalization. `tests/yaml_policy_invalidation.rs` checks that early and late policies agree at different widths with LF, CRLF, and CR line endings.

`yaml_layout_only_policies` and `markdown_yaml_layout_only_policies` check that late compact and Markdown options refresh emission plans while preserving template bytes and parent headers. `markdown_late_yaml_template_after_layout` checks that a subsequent template policy invalidates preservation decisions retained by an earlier layout-only refresh. The public policy tests also exercise enabling and disabling compactness, mixed layout/template directives in either order, nested YAML replanning under late Markdown options, and an empty file delta with nondefault effective options.

The `markdown_nested_list_continuation_*` transcripts keep paragraphs after nested lists inside their outer items. These layouts use the existing list preservation behavior when they cannot be safely reflowed. The boundary case also checks that sibling markers and top-level paragraphs still delimit list items. `tests/nested_list_continuation.rs` checks line endings, wrap modes, and second passes through the CLI.

The `markdown_list_shifted_sibling_lazy_continuation` and `markdown_list_empty_item_pandoc_continuation` transcripts preserve layouts whose partial rewrites change item membership. Empty-item indentation can parse differently in GFM and Pandoc; preserving these layouts keeps both interpretations intact.

The `markdown_list_following_raw_blocks` and `markdown_list_child_raw_blocks` transcripts distinguish blocks outside a list from child blocks and lazy prose. They also preserve block-like lines inside multiline code spans and links.

The `markdown_list_wide_marker_raw_boundary`, `markdown_list_child_headings`, and `markdown_list_mixed_region_boundary` transcripts cover marker spacing, child headings, and adjacent mixed list/raw regions. These ambiguous regions remain unchanged, including marker padding; following outside prose can still be formatted. `external-tests/corpus/test_scaling.py` checks that alternating lists and fences do not repeatedly scan the remaining document. `markdown_list_heading_literal_controls` keeps embedded formatting and inline prose wrapping active around heading-like code content. `markdown_container_inline_html` distinguishes inline tags inside list and blockquote paragraphs from raw HTML blocks that start a paragraph or interrupt one, preserving sentence wrapping where the tags remain inline.

`markdown_sentence_no_answer` and `markdown_column_no_answer` cover both readings of `No.`: an answer ends a sentence and permits a line break, while `No.` before a number stays on the same line as the number. `tests/sentence_wrap.rs` checks both readings in sentence, column, and combined wrapping with LF, CRLF, and CR line endings, including second passes. `markdown_sentence_number_abbreviations` and `markdown_column_number_abbreviations` cover the other words that are abbreviations only before a number, such as `n.`, `p.`, and `sec.`, including a sentence-starting `c.` whose period is escaped because it would otherwise start a list. `markdown_sentence_technical_abbreviations` and `markdown_column_technical_abbreviations` cover the abbreviations Yamark adds to Pandoc's list, such as `Fig.` and `w.r.t.`, the case-sensitive boundary (`Etc.`), and both readings of `etc.` and `i.i.d.`, which are abbreviations only before a lowercase letter. `markdown_sentence_et_al` and `markdown_column_et_al` cover `al.`, which is an abbreviation unless the next whitespace-separated source token starts with an uppercase letter: `et al. We` ends a sentence, while `et al. (2020)`, `et al. showed`, an escaped `et al\.`, and `abbreviations.add "al."` do not. `markdown_sentence_abbreviation_closers` and `markdown_sentence_column_abbreviation_closers` cover abbreviations followed by closing quotation marks or brackets, such as `(e.g.)`: they do not end a sentence, and column wrapping may still break after them. The `markdown_*_period_reference` transcripts cover `&#46;` as an explicit sentence end in sentence and combined wrapping, including after abbreviations and before closing brackets. They also record that an escaped `\&#46;` and the hexadecimal form are ordinary text and that column wrapping alone keeps the reference without forcing a break. The `*_directive_abbreviations` transcripts cover `fmt: abbreviations.add` and `fmt: abbreviations.remove` in Markdown, YAML, Python, and R: each scope, a later directive overriding an earlier one, a correction that replaces a rule depending on the next token, and column wrapping. `markdown_directive_abbreviations_late_file_scope` applies file-scoped corrections to text before the directive. The `markdown_directive_abbreviations_unquoted`, `_no_words`, and `_no_period` transcripts record the errors for a missing or invalid word. `config_abbreviations` covers `[format.abbreviations]` in `yamark.toml` and a directive that overrides it. The `config_abbreviations_both_lists`, `_invalid_word`, `_not_strings`, and `_unknown_key` transcripts record the configuration errors.

The `config_exclude_*` transcripts cover `exclude` in the `[format]` table of `yamark.toml`. `config_exclude_stdin` returns excluded stdin unchanged, and `config_exclude_stdin_unmatched` formats another file under the same config. `config_exclude_explicit_path` counts an excluded explicit path as skipped. `config_exclude_directory_walk` counts files below an excluded directory as skipped and checks that their contents are unchanged. `config_exclude_patterns` covers directory, glob, anchored, and negated patterns. `config_exclude_parent_directory` keeps a file below an excluded directory excluded whether its `!` pattern comes before or after the directory pattern. `config_exclude_relative_ancestor` and `config_exclude_explicit_config` cover patterns relative to a config discovered in an ancestor or passed with `--config`; the latter also formats a file outside the config directory. `git_filter_clean_excluded` passes an excluded file through the clean filter unchanged. The `config_exclude_not_strings` and `_invalid_pattern` transcripts record the configuration errors. For non-UTF-8 input, `tests/spec_cli/commands.rs` covers byte pass-through for excluded stdin, and `tests/git_filter_paths.rs` covers adopting and checking a repository with an excluded UTF-16 file.

The `markdown_bom_*` transcripts read a first line holding only a byte order mark and spaces as blank before thematic breaks, paragraphs, and directives. `markdown_feff_content_setext` keeps U+FEFF later in the file and at the start of blockquote and footnote content as setext heading text.

`markdown_shortcode_nested_skip_file.case` verifies that `fmt: skip file` preserves a nested Markdown fence/div body exactly, including trailing spaces in shortcode arguments and ordinary prose. The `markdown_preserved_*.case` transcripts cover explicit node/region preservation, nested fragments, the linewise `fmt: on` boundary, and unchanged automatic fallback cleanup. `tests/markdown_preservation.rs` supplements these transcripts with exact LF, CRLF, CR, mixed-line-ending, EOF-without-newline, and second-pass checks.

`markdown_literal_crlf.case`, `markdown_literal_cr.case`, and `markdown_literal_mixed_endings.case` run `--diff` on byte-preserving fixtures in `tests/fixtures/`. The case parser and diff display use LF. The fixtures retain CRLF, bare CR, and mixed line endings, with Git attributes disabling checkout conversion. The transcripts show literal whitespace retention and surrounding formatting; `tests/multiline_literals.rs` checks the same fixtures' exact formatted bytes and second passes. `markdown_literal_line_endings_check.case` checks an already-formatted mixed-ending fixture, so a change to newline bytes alone fails even when it would be invisible in the diff display.

The `external_formatter_*.case` transcripts cover formatters that remove only the final LF from their output, as Ruff does for notebook cells. The CRLF and CR-only fixtures in `tests/fixtures/` disable Git newline conversion and use `--check` to catch changes to newline bytes. The LF transcript also shows code formatting in Markdown, Quarto, and YAML blocks. A configured Python command simulates the formatter without depending on the installed Ruff version; `tests/external_formatter_line_endings.rs` checks exact output bytes and second passes for LF, CRLF, and CR-only inputs.

`external_formatter_early_stdin_close.case` covers a successful formatter that closes stdin before reading it. The public CLI specifications repeat this with input larger than a pipe buffer and check that nonzero status, stderr, invalid UTF-8, and unsafe fence output still fail.

Git integration transcripts can add a `-- git-fixture` JSON object with `config` and `files` mappings and an optional `cwd` relative to the repository root (default `.`). The harness creates a temporary repository, applies the local Git settings, writes and commits the supplied files, and runs the recorded invocation there. Set `"setup-filter": true` to run `yamark git-filter setup` after the fixture commit. An optional `hard-links` mapping adds hard links from each key to its fixture file. An optional `symlinks` mapping adds working-tree links. Set `track-symlinks` to true to include them in the fixture commit. Each key names a link and each value names an existing file or directory, both relative to the fixture root. Windows skips the case if it lacks symlink privileges. Output uses `{{repo}}` for that temporary repository's absolute path. An optional `-- git-status` section records the expected subsequent `git status --porcelain` output. `git_filter_join_crlf.case` verifies that joining the filter keeps a CRLF checkout clean when `core.autocrlf=true`. The LF and explicit `eol=lf` companion cases cover the corresponding compatibility boundaries.

For Unix filename bytes that cannot be represented as UTF-8, `git-fixture` can also include a `unix-index-files` array. Each entry has `name_bytes` (an array of byte values) and `contents` (a string). The harness writes these files directly into Git's index and marks them `skip-worktree`, so the fixture does not depend on filesystem support for their names. Cases with this field run only on Unix. A fixture that needs to execute a POSIX shell script directly can specify `requires-unix`. The `git_filter_*non_utf8*.case` transcripts cover unrelated filenames and committed Markdown validation; `tests/git_filter_paths.rs` checks the complete native-filename lifecycle on Linux, where the working tree can contain these names.

For cases that depend on how the filesystem distinguishes names, set `"requires-case-sensitive": true` or `"requires-case-insensitive": true` in the Git fixture. The harness checks the fixture directory on disk.

The `git_filter_adopt_*.case` transcripts cover adoption with automatic CRLF conversion, LF checkouts, and explicit `eol` attributes overriding `core.autocrlf`. They record the staged status and use `-- git-index` and `-- git-worktree` JSON file mappings to check exact staged and checkout bytes. JSON newline escapes make the expected CRLF/LF distinction visible in the transcript.

The optional `-- git-backups` mapping checks original file bytes in the backup directory reported after an incomplete adoption rollback. The transcript uses `{{backups}}` for the directory after verifying its contents.

Use `-- next` for a second invocation in the same fixture. Each invocation has its own arguments, environment, and expected output. An optional `-- unlink` section names a fixture file to remove before that invocation. The hard-link retry case checks both files after the failed join, removes the extra link, and checks the successful join.

Use `git-after-commit` in a Git fixture to run an ordered list of Git argument arrays after creating its commit. The `git_filter_check_committed_selection` and `git_filter_check_removed_attributes` cases use it to change the index and checkout while verifying the original commit.

Set `"object-format": "sha1"` in a Git fixture when its protocol packets contain literal SHA-1 object IDs. Other fixtures use Git's default object format.
