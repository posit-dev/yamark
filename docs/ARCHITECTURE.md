# Architecture

Yamark has one formatting engine in one Cargo package. The CLI, Python distribution, and editor extension share that engine. Public behavior is specified by `website/` and public acceptance tests; this page describes the implementation responsibilities and invariants.

## Ownership

| Owner                                                                                 | Responsibility                                                           |
| ------------------------------------------------------------------------------------- | ------------------------------------------------------------------------ |
| `src/cli.rs`                                                                          | Arguments, command dispatch, and stdin.                                  |
| `src/workspace.rs` and `src/workspace/`                                               | File traversal, config discovery, file writes, and diff presentation.    |
| `src/config.rs` and `src/config/`                                                     | Config parsing, path overrides, file selection, and template delimiters. |
| `src/core/source.rs`                                                                  | Source storage, byte spans, and authored line endings.                   |
| `src/core/document.rs` and `src/core/parser.rs`                                       | Document model, parse/prepare/emit orchestration, and verification.      |
| `src/core/directives.rs`                                                              | Directive parsing, scopes, and effective formatting state.               |
| `src/core/markdown.rs` and `src/core/markdown/`                                       | Markdown block recognition, recursive children, and prepared emission.   |
| `src/core/wrap.rs` and `src/core/wrap/`                                               | Inline recognition, retained literals, wrapping, tables, and containers. |
| `src/core/yaml.rs` and `src/core/yaml/`                                               | YAML parsing, formatting plans, and block/flow emission.                 |
| `src/core/yaml_model.rs`, `yaml_scan.rs`, `yaml_scalar.rs`, and `yaml_equivalence.rs` | YAML representation, scanning, scalar semantics, and verification.       |
| `src/core/source_lang.rs`                                                             | Marked Markdown and YAML inside Python and R source.                     |
| `src/core/emit.rs`                                                                    | Shared tree emission, recursive formatting, and output cleanup.          |
| `src/plugins/`                                                                        | Embedded formatter selection and subprocess invocation.                  |
| `src/json_to_yaml.rs` and `src/json5_to_yaml.rs`                                      | Explicit JSON-family conversion, separate from source formatting.        |
| `editors/vscode/`                                                                     | Editor commands, process invocation, and formatting integration.         |

The private child modules separate responsibilities without changing the public entry points. Keep those boundaries narrow; extraction alone does not justify a new public API or Cargo crate.

## Source and formatting state

Parsing retains source spans and line endings. Prepared output must respect the effective directive state, including file-scoped directives discovered after an earlier node. Recursive Markdown fences, front matter, YAML scalars, and marked source-language regions use the same formatting pipeline.

Explicit preservation and recognized inline literals carry protected byte ranges through nested output. Surrounding editable text still receives normal cleanup. Automatic fallback for unsupported syntax has a different cleanup contract; see [Inline literal preservation](inline-literals.md). Do not broaden a byte-preservation claim to every unsupported construct.

Wrapping must preserve Markdown structure as well as fit the requested width. Moving a marker to a new line can create a list, heading, or other block. Literal and link boundaries must remain intact when planning breaks or restoring container prefixes.

YAML formatting retains unsupported source and checks scalar semantics when choosing spelling, quoting, folding, or collection layout. `--verify` reparses formatted output and checks the supported equivalence contract. It complements exact transcripts and external parser comparisons; it does not replace them.

Preserved YAML children retain their source prefixes. Planning propagates that indentation constraint through containing block collections, and emission keeps those collections at their source indentation while formatting editable siblings. Inline sequence mappings retain the corresponding marker-to-key spacing. Newly emitted literal scalar bodies use the emitted header's indentation rather than the original scalar's indentation.

Preserving a mapping value or sequence item includes its parent entry header, even when the scalar starts on a later line. Ordinary out-of-line scalars retain that layout when parent properties or comments would be lost by moving the value inline. Tags and anchors belong to the scalar's semantic model regardless of which line contains them; their source spans remain separate from the scalar content used for verification.

Compact sequence ancestors can share a physical header with a preserved child. Emission records the ancestor prefix's output boundary so copying that header replaces the already-emitted markers once; later siblings keep their own output. Explicitly formatted scalars retain parent comments and intervening trivia in place, with the same container indentation constraint as preserved values.

The parser builds a nested document for each active Markdown scalar, including one tagged on its parent line. It decodes inline text and removes YAML indentation from block bodies. This keeps front matter and fenced YAML in the same order in the verification tree when an inline value becomes a block. Both forms use the enclosing document's formatter configuration.

The nested source retains an origin for diagnostics. Byte spans and line indexes remain local to that source. Dedented blocks retain physical line numbers. Escapes and folding can change the number of lines in a quoted value, so diagnostics in decoded text point to the opening quote. Nested fences inherit that location.

Explicit indentation indicators use the enclosing YAML parent's indentation, including when the header starts on a later line. Emission restores YAML indentation around the formatted Markdown.

Ordinary Markdown wrapping plans are created and resolved one node at a time after directive policy settles. Explicit Markdown targets still prepare during parsing to retain diagnostic and skip precedence. Validation keeps the parsed structure without allocating ordinary emission drafts. Scalar spelling alternatives share a temporary decoded value, and wrapped YAML lines borrow slices of that value rather than copying each line.

Block scalar comments are content only at or beyond the explicit or inferred content indentation. A dedented comment ends the body and remains available to YAML directive processing. When a YAML comment follows a scalar, its content and containing collections retain their source indentation so formatting cannot absorb that comment into the value. Blank embedded output followed by a comment indented beyond the YAML parent is rejected: there is no content left to establish that boundary, and changing the comment's indentation or the embedded target's scalar style is unsupported.

When converting plain or quoted scalars to block style, `ScalarBlockLayout` checks the following blank lines and the first nonblank line. Keep the original style if the new body would absorb whitespace, a newline or an indented comment. Expansion removes the closing delimiters of a flow collection, so only its last child inherits this boundary. Each earlier child ends at the next entry.

When rewrapping folded prose, keep the last line ending and following blank lines together. They may have been outside a collection before expansion. Copy them verbatim if the block margin stays the same. When it changes, shift the margin with the text so any extra spaces remain part of the value.

New and existing Markdown blocks share one indentation rule. Empty lines keep only their line endings, including any blank lines immediately following an inline target converted to a block. Spaces beyond the block margin remain content. The new body starts beyond any following comment's indentation so the comment stays outside the value.

An implicit block needs a line that sets its margin. Keep formatted inline Markdown quoted when every line is empty or the first nonempty line starts with a space. Otherwise a following comment can become the first content line, or YAML can consume Markdown indentation. An existing block of blank lines without an explicit margin keeps its source body.

Block scalars have no escape syntax. Check the decoded value, or the formatted Markdown, before choosing a block. Tabs and physical line breaks fit a literal block. Characters such as U+FEFF still need quotes.

Plain scalars below a mapping key or with a hanging indent keep their line breaks. The emitter shifts all lines by the same amount. For a value below its key, the leftmost nonblank line sets the baseline. For an inline value, the emitter leaves enough space before the first word to keep every continuation indented past the enclosing key or dash. A retained root scalar stays in its original column so an indented `---` cannot become a document marker. A flow mapping that cannot render a retained break keeps its source indentation even in compact mode.

Retained quoted continuations keep their source indentation when the parent moves left. YAML quoted line folding discards that physical indentation; retaining it accommodates continuations left of the opening quote and keeps indented document-marker text inside the scalar. Moving the parent right still shifts the continuation lines with it.

## Markdown list recognition and layout

Paragraph boundaries follow Pandoc's single-line setext heading rule. Once a paragraph has begun, a later text/underline pair, thematic-break markers, list markers, and pipe-table-looking lines remain paragraph text. These checks precede generic raw-block recognition so it cannot promote a continuation into a new block. Nested lists use their separate container recognizer and still need no blank before a sublist. Fences still interrupt paragraphs to match knitr chunk detection.

`markdown/list.rs` owns the authored structure inside a recognized list span. Its compact item vector records parent IDs, marker and checkbox spans, source indentation, and content offsets. Its ordered block vector records paragraph spans, blank runs, and recursive child blocks with their owning item. These spans are relative to the enclosing list slice; public document-node spans remain absolute in their source buffer.

`markdown/containers.rs` owns the outer list boundary and conservative capability checks. Those checks consult the recorded item's indentation instead of reconstructing the current item from each line. Recognition of a child is not itself permission to rewrite its enclosing list: mixed raw regions, shifted siblings, child headings, and ambiguous ancestor continuations retain their existing preservation boundaries. Low-indent prose can lazily continue an item's paragraph, so the outer boundary includes it and any later indented paragraphs. List planning preserves the span when its continuation layout is unsupported; raw-region boundaries retain their separate extension scan.

`markdown/planning.rs` retains the list structure until effective directives settle. Ordinary lists defer inline drafts until finalization, which resolves one document node at a time; explicit Markdown targets still prepare early to preserve diagnostic precedence. A late layout or template policy can rebuild the draft from the retained structure without recognizing list ownership again. The structure is released during finalization, before emission.

`wrap/containers.rs` consumes these records to construct paragraph prefixes and recursive child plans. It does not split raw text into independent simple/rich lists. A paragraph after a fence still belongs to its recorded item, and nested continuation lines use the recorded nested owner. Authored child indentation is retained independently of normalized output marker spacing. Layout declines a rewrite if shortening a marker would move a child across the four-space indented-code boundary, or would leave a fenced div off the item's content column, where Pandoc no longer recognizes it. A fenced div child extends to its matching closing fence, including blank lines, and a grid table border starts a child block. Checkbox text affects prose alignment, but never the structural content column used to recognize children. Structural prefix slicing counts authored ASCII spaces; Unicode whitespace in content cannot be turned into a byte offset on another line.

The public standalone `format_markdown_list` helper uses the same recognizer and layout implementation. Other container kinds retain their existing paths. This is a bounded list refactor, not a new generic Markdown syntax tree or a promise that each byte is visited once: outer-boundary discovery, structural recognition, capability checks, and inline layout remain distinct walks. Source spans and per-block planning keep the representation compact; the existing allocation and peak-memory checks protect the ordinary Markdown path.

When extending list children, define their source boundary and item ownership in `markdown/list.rs`, then check whether the conservative capability rules permit the rewrite. Reuse the generic child-plan path where possible. Add public examples that prove useful formatting and preservation boundaries, including the construct before and after another child. The [Markdown development group](DEVELOPMENT.md#validation) is the focused check; the full gate still applies before handoff.

With `format-trace` enabled, diagnostics inspect finalized retained preservation and layout decisions. A nominal formatting node can still have no usable plan; that is reported as skipped. Explicitly preserved parents and skipped documents do not produce success messages for descendants that emission will never enter. Tracing does not run a second recognizer.

## YAML parsing and planning

`O'Brien`, `*O'Brien`, and `'O''Brien'` begin with different tokens. The first is plain text, the second an alias, and the third a quoted scalar. The writer receives that distinction from the parser.

| Decision                                    | Owner under `src/core/`                                                      | Example                                                                        |
| ------------------------------------------- | ---------------------------------------------------------------------------- | ------------------------------------------------------------------------------ |
| Where does a token end?                     | `yaml_scan/tokens.rs`                                                        | The apostrophe in `Sam's hat` is part of a plain scalar.                       |
| Which node owns the value and its comments? | `yaml/parse.rs`, `yaml/flow_parse.rs`                                        | In `- api:v1: [a,b]`, the second colon separates the key and value.            |
| Which source must stay intact?              | `yaml/policy.rs`                                                             | An existing collection containing `*O'Brien` keeps its spelling.               |
| How is a value spelled and measured?        | `yaml/scalar.rs`, `yaml/inline.rs`                                           | A comma can be plain text in a block and require quoting in brackets.          |
| Where does a child fit?                     | `yaml/plan.rs`                                                               | A mapping after a dash starts two columns past the dash at every indent width. |
| Which bytes should be written?              | `yaml/emit.rs`, `yaml/flow_emit.rs`, `yaml/block_scalar.rs`, `yaml/table.rs` | A retained value may include a parent header already started on the same line. |

### Recognize the source

`SourceBuffer::line_indices` gives every parser the physical lines covered by a byte span. The YAML parser usually needs just those indices. A full `YamlLineScan` supplies per-line tokens when checking for active directives around unsupported indentation or a BOM-prefixed root.

The line scanner, block separator queries, flow parser and standalone formatters read the same borrowed tokens. A quote opens quoted text only at a node boundary. Whole-line scans use `line_token_start` to skip a byte order mark and a document marker in column one. A colon inside an anchor or alias belongs to its name. Use token spans for these decisions. Searching the enclosing line for punctuation can mistake a literal, comment or property for structure.

In `!!str build: [a,b]`, the tag belongs to the key. The collection can expand below it. In `!!str : [a,b]`, the tag occupies the entire key span. Keep the separator gap or the colon would extend the tag. In `build*: &db:1 [a,b]`, the anchor belongs to the list and the asterisk is plain text. The parsed collection can retain this entry while its siblings still format.

`YamlParser` owns the input cursor, trivia, directives, semantic nodes and source spans. `parse_entry_value` handles implicit mapping values, explicit mapping values and sequence items. `EntryKind` identifies where compact collections or indentless lists are legal. A directive between two dashes can affect the following rows. Both dashes still belong to one sequence and share its indentation constraint. `Document::yaml_sequence_sections` stores only the ranges that need table alignment or verbatim output.

After a dash or an explicit `?` or `:`, `parse_compact_collection` recognizes nested block collections. In `? ? token`, the inner pair has an omitted value. Its key belongs to a mapping even though the line has no colon.

Check for a child before consuming the following comments. Reading them applies directives, which may belong to a sibling or the next document. When an entry has a child below the marker, the entry owns the marker's comment. Otherwise the scalar owns an ordinary trailing comment, even when the value is empty. A same-line directive stays on the marker. If it requests Markdown for an empty value, write `""` below the directive so that it still applies on the next pass.

`flow_entry_at` recognizes layout cues on the value line and on the next line. In `: {a: b}: c`, the colon after the closing brace makes `{a: b}` a key. A lone `[` followed by a block dash asks to collapse the list. Read the items as block nodes so a literal `]` in an item cannot close the list.

`YamlTemplatePresence` shares facts about possible template openers between parsing and planning. The parser records Markdown targets in source order as it attaches scalar properties. A skipped mapping or group of rows drops its own targets. A file skip ends YAML parsing at the directive and discards all targets. Waiting until skip scopes are known keeps diagnostics from skipped text out of the result.

A block mapping or sequence can span both `fmt: off` and `fmt: on`. Apply `off` to individual entries so a later `on` can take effect inside the block. Record whether formatting was off at the key or dash before parsing its child. The writer can then copy the header and still format later entries. An explicit `fmt: skip` continues to preserve its entire target.

Each YAML node inherits the directives active at its opening byte. A collection enters the arena after its children, so source positions determine which file directives came later. Group nodes by their first later file directive and combine those directives from the end of the file. This applies the latest setting for each option and abbreviation to each earlier node and its nested Markdown in one update. Later exceptions keep their own settings.

The parser then records document markers. Validation stops here. Keep target diagnostics and original source coordinates in this phase.

### Plan the complete tree

`YamlPlanner` visits children before their parents in arena order. It resolves preservation, measures candidate layouts and propagates source indentation constraints. A retained child pins the margin of its block collection. A formatter that can decline an embedded target at write time needs the same constraint.

The second traversal starts at each root. For each value it places, the planner computes a block position and an optional inline column. A parent comment can close the inline position while the block below it still moves. `BlockPosition` applies the same rules to authored and expanded collections. Sibling keys and indentless lists align with the first key after a dash. Nested mappings and scalar bodies use the configured indentation.

Placement can discover that an entry must keep its source. For example, an unmatched `[` asks for a one-line list that may only fit at some columns. If it cannot fit, its original header fixes the margin of its siblings too. Propagate each new constraint through the parents and place the affected layout again. Each repeat retains at least one additional entry. A fresh layout starts without these width-dependent decisions.

`block_mapping_entry` and `sequence_parts` identify the values that need individual placement and emission. Table sections, skipped rows and explicit pairs with intervening comments own their entire spans. Testing an unused layout inside one of those spans could cancel a sibling's rewrite.

A required parent-entry boundary is a source fact. A cached preservation decision (`YamlAstNode::must_preserve_source`) depends on current policy. When an outer document replans nested YAML, `YamlPlanRefresh::for_delta` classifies each directive field. Layout changes clear widths and recompute plans. Changes to preservation, target eligibility or template delimiters also clear cached preservation decisions. Both paths reuse the source boundaries and parsed tree. Even an empty delta can carry different base options. See `tests/yaml_policy_invalidation.rs`.

### Write the chosen layout

`Inline` measures and writes through the same traversal. Choose `Block` for a value exposed by expansion, `Flow` for a child still inside brackets or braces, and `Compact` to collapse a block collection. Keep separators, quoting and eligibility together so the measured width describes the emitted text. For example, a tab after a comma disappears when the writer adds a space. A tab inside a scalar needs quoting in both block and flow style. Tables use the same field visitor for eligibility and alignment.

Measure and write a shorthand pair such as `[os:     linux]` as `[os: linux]`. Counting the original padding can cause expansion on one pass and compaction on the next. The spelling stays the same when a directive compacts the parent list. Keep an explicit pair such as `[? os: linux]` or a pair with an omitted key or value intact so neighboring pairs can still format.

`InlineOutput::expanded_key` accounts for the position of a key when braces disappear. At column zero, a key such as `"--- foo"` needs its quotes. A shorthand pair such as `[x: "a\nb"]` needs a block mapping when the brackets disappear. Check that the pair fits after the dash, then lay out its value like any other mapping value, including the new body indentation and following blank lines.

`BlockEntry` writes keys and dashes. It checks whether to copy the complete source entry before writing the marker. External formatters receive dedented code. Restoring the YAML margin must preserve all indentation returned by the formatter.

If expansion needs a nested block spelling that Yamark cannot produce, the planner marks the containing document for retention. A layout refresh replaces that decision. Retention required by the input syntax survives a refresh. The writer visits siblings before restoring the document so errors in embedded formatters remain visible.

Start with a failing [CLI transcript](../tests/cases/README.md) and run [the YAML development checks](DEVELOPMENT.md#validation). Use an editable sibling to prove that preservation stays local. A shared parser can make the same mistake on both sides of `--verify`, so also check decoded values with an independent reader. `tests/yaml_planning_contracts.rs` covers the public parsing and preparation boundaries. Trace counters measure ingestion passes.

## Process and file boundaries

Workspace traversal owns configuration discovery and writes. Format stdin uses its virtual path for file kind and configuration without reading that path. The `to-yaml` command converts stdin according to its JSON-family suffix.

Ignore files only prune directory walks. The walker also prunes version control metadata and default exclusions. It consults the enclosing config before entering a normally skipped directory. A single `include` pattern must both name that directory in its literal prefix and match the file. This keeps a broad pattern from selecting siblings of a named exception.

File selection applies to walks, explicit paths and stdin. `[format] exclude` takes precedence over `include`. CLI globs narrow the selection independently, since installing them as walker overrides could restore ignored files. Yamark skips excluded files before reading them and returns excluded stdin as bytes without decoding. Selection patterns match written names below the config directory, including the names of symbolic links. `[paths]` keys match a file's resolved location.

The plugin registry selects embedded formatters. External process code owns stdin/stdout exchange and diagnostics; recursive emitters own dedenting, reindenting, and restoring structural delimiters. Keep these responsibilities separate when changing an external formatter contract.

The editor extension passes text to the CLI and applies returned edits. It does not maintain an independent Markdown or YAML formatter.
