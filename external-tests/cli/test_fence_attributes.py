"""Fence header normalization preserves Pandoc attribute values and classes."""

import pytest
from test_sentence_wrap import format_markdown, markdown_ast


@pytest.mark.parametrize("opening", ["{.text %s}", "text {%s}"])
@pytest.mark.parametrize(
    "attributes",
    [
        r"title=a\  .x",
        r"title=left\ .text",
        "title=a\\\t .x",
        "title=a\u00a0b",
        'title="a\u00a0b"',
        "title='two   words'",
        'title="a\tb"',
    ],
)
def test_fence_attributes_preserve_pandoc(opening: str, attributes: str) -> None:
    source = f"``` {opening % attributes}\nbody\n```\n"
    output = format_markdown(source, "sentence")
    assert markdown_ast(output, "markdown") == markdown_ast(source, "markdown")
    assert format_markdown(output, "sentence") == output
