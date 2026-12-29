"""Check layout changes with an independent YAML 1.2 reader."""

from pathlib import Path

import pytest
from _support import run_command
from yaml12 import read_yaml


def check_layout(path: Path, source: str, *options: str) -> None:
    path.write_bytes(source.encode())
    before = read_yaml(path, multi=True)
    command = ("yamark", "format", "--verify", *options, path)
    run_command(*command, cwd=path.parent)
    first = path.read_bytes()
    assert read_yaml(path, multi=True) == before
    run_command(*command, cwd=path.parent)
    assert path.read_bytes() == first


@pytest.mark.parametrize("blank", ["", " " * 12], ids=["empty", "indented"])
@pytest.mark.parametrize("value", [r'"x\n\n"', '"one two three four five six seven"'])
def test_scalar_before_blank_line(tmp_path: Path, blank: str, value: str) -> None:
    check_layout(
        tmp_path / "rows.yaml",
        f"- {{id: 1, text: {value}}}\n{blank}\n- next\n",
        "--line-width",
        "20",
        "--prose-width",
        "20",
    )


def test_comment_after_scalar(tmp_path: Path) -> None:
    check_layout(
        tmp_path / "note.yaml",
        "# fmt: compact=false scope=file\n"
        'text: "x\\ny"\n'
        "    \t# outside\n"
        "body: |-\n"
        "      hello\n"
        "    \t# outside\n",
        "--indent-width",
        "4",
    )


@pytest.mark.parametrize("indent", ["1", "2", "3", "4"])
@pytest.mark.parametrize("compact", [(), ("--compact",)], ids=["normal", "compact"])
def test_collection_columns(
    tmp_path: Path, indent: str, compact: tuple[str, ...]
) -> None:
    check_layout(
        tmp_path / "rows.yaml",
        "- {os: linux, r: devel}\n"
        "- rows:\n"
        '  - {id: 1, tags: ["x":1]}\n'
        "  note: # keep\n"
        "    text\n"
        "---\n"
        "job: # keep\n"
        " - {id: 1, os: [a]}\n"
        "other: [a,b]\n",
        "--indent-width",
        indent,
        "--line-width",
        "21",
        *compact,
    )
