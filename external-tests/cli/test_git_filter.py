"""Run via `uv run external-tests/run.py --suite cli/test_git_filter.py`."""

from __future__ import annotations

import os
import shlex
import shutil
import subprocess
from pathlib import Path
from tempfile import TemporaryDirectory

import pytest

from _support import decode_output, run_cli_case


def test_git_filter_clean_writes_sentence_per_line_markdown_to_stdout() -> None:
    run_cli_case(
        "yamark git-filter clean --stdin-filename post.md",
        stdin="First sentence. Second sentence? Third sentence!\n",
        stdout="First sentence.\nSecond sentence?\nThird sentence!\n",
        stderr="",
    )


@pytest.mark.parametrize("filter_command", ["clean", "smudge"])
def test_git_filter_compacts_pipe_tables_for_minimal_diffs(
    filter_command: str,
) -> None:
    run_cli_case(
        f"yamark git-filter {filter_command} --stdin-filename post.md",
        stdin=(
            "| package | label |\n"
            "|---|---|\n"
            "| dplyr | tidy |\n"
            "| data | wide |\n"
        ),
        stdout=(
            "| package | label |\n"
            "| --- | --- |\n"
            "| dplyr | tidy |\n"
            "| data | wide |\n"
        ),
        stderr="",
    )


def test_git_filter_help_explains_git_config_and_attributes() -> None:
    result = run_cli_case(
        "yamark git-filter --help",
        stderr="",
        stdout_contains=[
            "Git clean/smudge filter helpers for Markdown files",
            "yamark git-filter adopt",
            "yamark git-filter join",
            "yamark git-filter check",
            "yamark git-filter setup",
            (
                "git config filter.yamark-md.clean "
                '"yamark git-filter clean --stdin-filename %f"'
            ),
            (
                "git config filter.yamark-md.smudge "
                '"yamark git-filter smudge --stdin-filename %f '
                '--markdown-wrap-at-column 72"'
            ),
            'git config filter.yamark-md.process "yamark git-filter process"',
            "Git only runs the filter for paths matched by attributes",
            "*.md filter=yamark-md",
            "*.qmd filter=yamark-md",
            "*.Rmd filter=yamark-md",
            "*.rmd filter=yamark-md",
        ],
    )

    assert "yamark format --stdin-file-path" not in decode_output(result.stdout)


def test_git_filter_smudge_wraps_markdown_to_configured_column() -> None:
    run_cli_case(
        (
            "yamark git-filter smudge --stdin-filename post.md "
            "--markdown-wrap-at-column 32"
        ),
        stdin="Alpha beta gamma delta epsilon zeta eta theta iota kappa lambda.\n",
        stdout="Alpha beta gamma delta epsilon\nzeta eta theta iota kappa\nlambda.\n",
        stderr="",
    )


def test_git_filter_smudge_wraps_markdown_to_default_column_72() -> None:
    run_cli_case(
        "yamark git-filter smudge --stdin-filename post.md",
        stdin=(
            "Alpha beta gamma delta epsilon zeta eta theta iota kappa lambda "
            "mu nu xi omicron pi rho sigma tau.\n"
        ),
        stdout=(
            "Alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi\n"
            "omicron pi rho sigma tau.\n"
        ),
        stderr="",
    )


def test_git_filter_wrap_overrides_document_wrap_and_preserves_mode_key() -> None:
    run_cli_case(
        (
            "yamark git-filter smudge --stdin-filename post.md "
            "--markdown-wrap-at-column 48"
        ),
        stdin=(
            "---\n"
            "editor_options:\n"
            "  markdown:\n"
            "    mode: gfm\n"
            "    wrap: sentence\n"
            "---\n\n"
            "First sentence. Second sentence? Third sentence!\n"
        ),
        stdout=(
            "---\n"
            "editor_options:\n"
            "  markdown:\n"
            "    mode: gfm\n"
            "    wrap: sentence\n"
            "---\n\n"
            "First sentence. Second sentence? Third sentence!\n"
        ),
        stderr="",
    )


def test_git_filter_clean_formats_markdown_front_matter() -> None:
    run_cli_case(
        "yamark git-filter clean --stdin-filename post.qmd",
        stdin="---\ntags: [rust,yaml]\n---\n\nFirst sentence. Second sentence?\n",
        stdout="---\ntags: [rust, yaml]\n---\n\nFirst sentence.\nSecond sentence?\n",
        stderr="",
    )


def test_git_filter_smudge_formats_markdown_front_matter() -> None:
    run_cli_case(
        "yamark git-filter smudge --stdin-filename post.Rmd",
        stdin="---\ntags: [r,markdown]\n---\n\nBody\n",
        stdout="---\ntags: [r, markdown]\n---\n\nBody\n",
        stderr="",
    )


def test_git_filter_rejects_non_markdown_stdin_filename() -> None:
    run_cli_case(
        "yamark git-filter clean --stdin-filename notes.txt",
        stdin="First sentence. Second sentence?\n",
        status=1,
        stdout="",
        stderr=None,
        stderr_contains="unsupported Git filter path",
    )


def test_git_filter_adopt_stages_shared_attributes_and_normalized_blobs() -> None:
    with TemporaryDirectory(prefix="yamark-pytest-git-") as temp:
        repo = Path(temp)
        path = "docs/post.md"

        init_repo(repo)
        target = repo / path
        target.parent.mkdir(parents=True)
        target.write_text(
            (
                "Alpha beta gamma delta epsilon zeta eta theta iota kappa "
                "lambda mu nu xi omicron pi rho sigma tau. Second sentence?\n"
            ),
            encoding="utf-8",
        )
        run_git(repo, "add", path)
        run_git(repo, "commit", "-m", "Initial docs")

        result = run_yamark(
            repo,
            "git-filter",
            "adopt",
            "--markdown-wrap-at-column",
            "32",
        )

        assert "Adopted yamark Git filter" in result.stdout
        assert (repo / ".gitattributes").read_text(encoding="utf-8") == (
            "*.md filter=yamark-md\n"
            "*.qmd filter=yamark-md\n"
            "*.Rmd filter=yamark-md\n"
            "*.rmd filter=yamark-md\n"
        )
        assert run_git(repo, "diff", "--name-only").stdout == ""
        assert run_git(repo, "diff", "--cached", "--name-only").stdout == (
            ".gitattributes\n"
            f"{path}\n"
        )
        assert run_git(repo, "show", f":{path}").stdout == (
            "Alpha beta gamma delta epsilon zeta eta theta iota kappa lambda "
            "mu nu xi omicron pi rho sigma tau.\n"
            "Second sentence?\n"
        )
        assert target.read_text(encoding="utf-8") == (
            "Alpha beta gamma delta epsilon\n"
            "zeta eta theta iota kappa lambda\n"
            "mu nu xi omicron pi rho sigma\n"
            "tau. Second sentence?\n"
        )


def test_git_filter_exposes_like_for_like_vscode_diff_sources() -> None:
    with TemporaryDirectory(prefix="yamark-pytest-git-") as temp:
        repo = Path(temp)
        path = "docs/post.md"

        init_repo(repo)
        target = repo / path
        target.parent.mkdir(parents=True)
        target.write_text(
            (
                "Alpha beta gamma delta epsilon zeta eta theta iota kappa "
                "lambda mu nu xi omicron pi rho sigma tau. Second sentence?\n"
            ),
            encoding="utf-8",
        )
        run_git(repo, "add", path)
        run_git(repo, "commit", "-m", "Initial docs")
        run_yamark(
            repo,
            "git-filter",
            "adopt",
            "--markdown-wrap-at-column",
            "32",
            path,
        )
        run_git(repo, "commit", "-m", "Adopt yamark filter")

        smudged_head = target.read_text(encoding="utf-8")
        target.write_text(
            smudged_head.replace("Second sentence?", "Changed sentence?"),
            encoding="utf-8",
        )

        assert run_git(repo, "cat-file", "--filters", f":{path}").stdout == smudged_head

        run_git(repo, "add", path)
        assert run_git(repo, "show", f"HEAD:{path}").stdout == (
            "Alpha beta gamma delta epsilon zeta eta theta iota kappa lambda "
            "mu nu xi omicron pi rho sigma tau.\n"
            "Second sentence?\n"
        )
        assert run_git(repo, "show", f":{path}").stdout == (
            "Alpha beta gamma delta epsilon zeta eta theta iota kappa lambda "
            "mu nu xi omicron pi rho sigma tau.\n"
            "Changed sentence?\n"
        )


def test_git_filter_join_refuses_when_branch_is_behind_upstream() -> None:
    with TemporaryDirectory(prefix="yamark-pytest-git-") as temp:
        root = Path(temp)
        origin = create_origin_with_initial_docs(root)
        contributor = root / "contributor"
        maintainer = root / "maintainer"
        path = "docs/post.md"

        run_git(root, "clone", os.fspath(origin), os.fspath(contributor))
        run_git(root, "clone", os.fspath(origin), os.fspath(maintainer))
        configure_git_user(maintainer)
        run_yamark(maintainer, "git-filter", "adopt", "--markdown-wrap-at-column", "32")
        run_git(maintainer, "commit", "-m", "Adopt yamark filter")
        run_git(maintainer, "push")
        run_git(contributor, "fetch")

        result = run_yamark_failure(contributor, "git-filter", "join")

        assert result.returncode == 1
        assert "Run git pull --ff-only first" in result.stderr
        assert (contributor / path).read_text(encoding="utf-8") == (
            "Alpha beta gamma delta epsilon zeta eta theta iota kappa "
            "lambda mu nu xi omicron pi rho sigma tau. Second sentence?\n"
        )


@pytest.mark.parametrize("autocrlf,eol", [("false", "lf"), ("true", "crlf"), ("true", "lf")])
def test_git_filter_join_installs_local_config_and_keeps_checkout_clean(
    autocrlf: str, eol: str
) -> None:
    with TemporaryDirectory(prefix="yamark-pytest-git-") as temp:
        root = Path(temp)
        origin = create_origin_with_initial_docs(root)
        maintainer = root / "maintainer"
        contributor = root / "contributor"
        path = "docs/post.md"

        run_git(root, "clone", os.fspath(origin), os.fspath(maintainer))
        configure_git_user(maintainer)
        (maintainer / ".gitattributes").write_text(
            f"*.md text eol={eol}\n", encoding="utf-8", newline="\n"
        )
        run_git(maintainer, "add", ".gitattributes")
        run_git(maintainer, "commit", "-m", "Set checkout line endings")
        run_yamark(maintainer, "git-filter", "adopt", "--markdown-wrap-at-column", "32")
        run_git(maintainer, "commit", "-m", "Adopt yamark filter")
        run_git(maintainer, "push")
        run_git(
            root, "clone", "-c", f"core.autocrlf={autocrlf}",
            os.fspath(origin), os.fspath(contributor),
        )

        result = run_yamark(
            contributor,
            "git-filter",
            "join",
            "--markdown-wrap-at-column",
            "32",
        )

        assert "Joined yamark Git filter" in result.stdout
        assert run_git(contributor, "status", "--porcelain").stdout == ""
        info_attributes = contributor / ".git/info/attributes"
        assert not info_attributes.exists() or info_attributes.read_text(
            encoding="utf-8"
        ) == ""
        assert (
            "git-filter clean --stdin-filename %f"
            in run_git(contributor, "config", "filter.yamark-md.clean").stdout
        )
        check = run_yamark(
            contributor,
            "git-filter",
            "check",
            "--markdown-wrap-at-column",
            "32",
        )
        assert "yamark Git filter check passed for 1 Markdown file(s)." in check.stdout
        expected = (
            "Alpha beta gamma delta epsilon\n"
            "zeta eta theta iota kappa lambda\n"
            "mu nu xi omicron pi rho sigma\n"
            "tau. Second sentence?\n"
        )
        assert (contributor / path).read_bytes() == expected.replace(
            "\n", "\r\n" if eol == "crlf" else "\n"
        ).encode("utf-8")


@pytest.mark.parametrize(
    ("direction", "skip_hash"), [("clean", False), ("smudge", False), ("smudge", True)]
)
def test_persistent_git_filter_observes_config_changes(
    tmp_path: Path, direction: str, skip_hash: bool,
) -> None:
    repo = tmp_path
    init_repo(repo)
    run_git(repo, "config", "core.autocrlf", "false")
    run_git(repo, "config", "index.skipHash", str(skip_hash).lower())
    original = b"#   Keep\n"
    formatted = b"# Keep\n"
    (repo / "doc.md").write_bytes(original)
    run_git(repo, "add", "doc.md")
    run_yamark(repo, "git-filter", "setup")
    if direction == "clean":
        args = ["hash-object", "--stdin-paths"]
        request = b"doc.md\n"
    else:
        args = ["cat-file", "--batch=%(objecttype)", "--filters"]
        oid = run_git(repo, "rev-parse", ":doc.md").stdout.strip()
        request = f"{oid} doc.md\n".encode()

    with subprocess.Popen(
        ["git", *args], cwd=repo, stdin=subprocess.PIPE, stdout=subprocess.PIPE
    ) as git:
        def check_response(expected: bytes) -> None:
            assert git.stdin is not None and git.stdout is not None
            git.stdin.write(request)
            git.stdin.flush()
            if direction == "clean":
                digest = subprocess.check_output(
                    ["git", "hash-object", "--stdin"], cwd=repo, input=expected
                )
                assert git.stdout.readline() == digest
            else:
                assert git.stdout.readline() == b"blob\n"
                assert git.stdout.readline() == expected
                assert git.stdout.readline() == b"\n"

        check_response(formatted)
        (repo / "yamark.toml").write_bytes(b"[format]\nexclude = ['doc.md']\n")
        if direction == "smudge":
            run_git(repo, "add", "yamark.toml")
        check_response(original)
    assert git.returncode == 0


def test_git_filter_config_spelling_for_utf16_checkout(tmp_path: Path) -> None:
    repo = tmp_path / "repo"
    repo.mkdir()
    init_repo(repo)
    run_git(repo, "config", "commit.gpgSign", "false")
    run_git(repo, "config", "core.hooksPath", ".git/no-hooks")
    (repo / ".gitattributes").write_bytes(b"*.md filter=yamark-md -text\n")
    (repo / "YAMARK.TOML").write_bytes(b"[format]\nexclude = ['NEWS.md']\n")
    original = b"\xff\xfeN\x00\n\x00"
    (repo / "NEWS.md").write_bytes(original)
    run_git(repo, "add", "-f", "--", ".gitattributes", "YAMARK.TOML")
    run_yamark(repo, "git-filter", "setup")

    add = subprocess.run(["git", "add", "-f", "--", "NEWS.md"], cwd=repo, capture_output=True)
    assert add.returncode != 0, add.stderr
    if (repo / "yamark.toml").is_file():
        assert b"rename the Git filter configuration file to exactly yamark.toml" in add.stderr
        run_git(repo, "config", "core.ignoreCase", "true")
        (repo / "YAMARK.TOML").rename(repo / "config.tmp")
        (repo / "config.tmp").rename(repo / "yamark.toml")
        add = subprocess.run(
            ["git", "add", "-A", "-f", "--", "yamark.toml", "NEWS.md"],
            cwd=repo, capture_output=True,
        )
        assert add.returncode != 0, add.stderr
        assert b"Use git mv to move it to a temporary name, then to yamark.toml" in add.stderr
        assert run_git(repo, "ls-files", "--", ":(icase)yamark.toml").stdout == "YAMARK.TOML\n"
    else:
        assert b"unsupported encoding: UTF-16 BOM" in add.stderr
    assert run_git(repo, "ls-files", "--", "NEWS.md").stdout == ""

    run_git(repo, "mv", "YAMARK.TOML", "config.tmp")
    run_git(repo, "mv", "config.tmp", "yamark.toml")
    run_git(repo, "add", "-f", "--", "NEWS.md")
    run_git(repo, "commit", "-qm", "Exclude news")
    run_yamark(repo, "git-filter", "check")
    checkout = tmp_path / "copy"
    run_git(repo, "worktree", "add", "--detach", str(checkout), "HEAD")
    assert (checkout / "NEWS.md").read_bytes() == original


def test_delegated_smudge_rejects_unsupported_index_path(tmp_path: Path) -> None:
    repo = tmp_path
    init_repo(repo)
    (repo / "file.txt").write_bytes(b"original\n")
    run_git(repo, "add", "file.txt")
    run_yamark(repo, "git-filter", "setup")
    (repo / ".git/info/attributes").write_bytes(b"file.txt filter=yamark-md\n")
    result = subprocess.run(
        [
            "git",
            "-c",
            'filter.yamark-md.smudge="$YAMARK_BIN" git-filter smudge --stdin-filename %f',
            "cat-file",
            "--filters",
            ":file.txt",
        ],
        cwd=repo,
        capture_output=True,
    )
    assert result.returncode != 0
    assert b"file.txt:1:1: error: unsupported Git filter path" in result.stderr
    assert result.stdout == b""


@pytest.mark.skipif(os.name != "posix", reason="POSIX Git shim controls the ref-change checkpoint")
def test_check_verifies_one_commit_when_head_moves(tmp_path: Path) -> None:
    repo = tmp_path / "repo"
    repo.mkdir()
    init_repo(repo)
    run_git(repo, "config", "commit.gpgSign", "false")
    run_git(repo, "config", "core.hooksPath", ".git/no-hooks")
    (repo / ".gitattributes").write_text("*.md filter=yamark-md\n")
    (repo / "first.md").write_text("#   First\n")
    run_git(repo, "add", "-f", "--", ".gitattributes", "first.md")
    run_git(repo, "commit", "-qm", "First")
    first_error = run_yamark_failure(repo, "git-filter", "check").stderr
    assert "first.md: roundtrip failure" in first_error

    (repo / "yamark.toml").write_text("[format]\nexclude = ['/first.md']\n")
    (repo / "second.md").write_text("#   Second\n")
    run_git(repo, "add", "-f", "--", "yamark.toml", "second.md")
    run_git(repo, "commit", "-qm", "Second")
    second = run_git(repo, "rev-parse", "HEAD").stdout.strip()
    assert "second.md: roundtrip failure" in run_yamark_failure(repo, "git-filter", "check").stderr
    run_git(repo, "update-ref", "HEAD", "HEAD^")

    # Advance HEAD once Git has returned the first commit's filter attributes.
    shim = tmp_path / "git"
    shim.write_text(
        '#!/bin/sh\ncase " $* " in\n'
        "  *' check-attr '*' --stdin '*)\n"
        '    "$REAL_GIT" "$@" || exit $?\n'
        '    exec "$REAL_GIT" update-ref HEAD "$NEXT_COMMIT" ;;\n'
        'esac\nexec "$REAL_GIT" "$@"\n'
    )
    shim.chmod(0o700)
    git = shutil.which("git")
    assert git is not None
    result = subprocess.run(
        [os.environ["YAMARK_BIN"], "git-filter", "check"], cwd=repo,
        env={**os.environ, "REAL_GIT": git, "NEXT_COMMIT": second,
             "PATH": os.pathsep.join([str(tmp_path), os.environ["PATH"]])},
        capture_output=True, text=True,
    )
    assert run_git(repo, "rev-parse", "HEAD").stdout.strip() == second
    assert result.returncode == 1
    assert result.stderr == first_error


def test_git_filter_check_rejects_non_roundtripping_committed_blob() -> None:
    with TemporaryDirectory(prefix="yamark-pytest-git-") as temp:
        repo = Path(temp)
        path = "docs/post.md"

        init_repo(repo)
        (repo / ".gitattributes").write_text("*.md filter=yamark-md\n", encoding="utf-8")
        target = repo / path
        target.parent.mkdir(parents=True)
        target.write_text("First sentence. Second sentence?\n", encoding="utf-8")
        run_git(repo, "add", ".gitattributes", path)
        run_git(repo, "commit", "-m", "Raw markdown")

        result = run_yamark_failure(repo, "git-filter", "check")

        assert result.returncode == 1
        assert f"{path}: roundtrip failure" in result.stderr
        assert "clean(smudge(blob)) != blob" in result.stderr


def test_merge_preserves_incoming_bytes_when_the_config_conflicts(tmp_path: Path) -> None:
    repo = tmp_path
    init_repo(repo)
    run_git(repo, "config", "commit.gpgSign", "false")
    run_git(repo, "config", "core.hooksPath", ".git/no-hooks")
    run_git(repo, "config", "merge.renormalize", "false")
    run_git(repo, "commit", "--allow-empty", "-qm", "base")
    run_yamark(repo, "git-filter", "setup")

    run_git(repo, "checkout", "-qb", "incoming")
    config = repo / "yamark.toml"
    config.write_bytes(b"[format]\nexclude = ['NEWS.md']\n")
    news = repo / "NEWS.md"
    incoming = b"\xff\xfeN\x00\n\x00"
    news.write_bytes(incoming)
    run_git(repo, "add", "-f", "--", config.name, news.name)
    run_git(repo, "commit", "-qm", "exclude UTF-16 news")

    run_git(repo, "checkout", "-q", "main")
    config.write_bytes(b"[format]\nexclude = ['other.md']\n")
    run_git(repo, "add", "-f", "--", config.name)
    run_git(repo, "commit", "-qm", "set local exclusions")
    merge = subprocess.run(["git", "merge", "--no-edit", "incoming"], cwd=repo, capture_output=True)
    assert merge.returncode == 1, merge.stderr
    assert run_git(repo, "ls-files", "--unmerged", "--", config.name).stdout
    assert news.read_bytes() == incoming


def test_mode_only_merge_preserves_newly_excluded_blob(tmp_path: Path) -> None:
    repo = tmp_path
    init_repo(repo)
    run_git(repo, "config", "commit.gpgSign", "false")
    run_git(repo, "config", "core.hooksPath", ".git/no-hooks")
    run_git(repo, "config", "core.autocrlf", "false")
    run_git(repo, "config", "core.filemode", "false")
    run_git(repo, "config", "merge.renormalize", "false")
    config, doc = repo / "yamark.toml", repo / "z.md"
    original = b"First sentence.\nSecond sentence.\n"
    doc.write_bytes(original)
    config.write_bytes(b"[format]\nexclude = ['other.md']\n")
    run_git(repo, "add", "-f", "--", config.name, doc.name)
    run_git(repo, "commit", "-qm", "base")
    run_git(repo, "checkout", "-qb", "incoming")
    config.write_bytes(b"[format]\nexclude = ['z.md']\n")
    run_git(repo, "add", "--", config.name)
    run_git(repo, "update-index", "--chmod=+x", "--", doc.name)
    run_git(repo, "commit", "-qm", "exclude executable document")
    run_git(repo, "checkout", "-q", "main")
    run_git(repo, "commit", "--allow-empty", "-qm", "diverge")
    run_yamark(repo, "git-filter", "setup")

    doc.unlink()
    run_git(repo, "restore", "--source=HEAD", "--", doc.name)
    assert doc.read_bytes() == b"First sentence. Second sentence.\n"
    run_git(repo, "merge", "--no-edit", "incoming")
    assert run_git(repo, "ls-files", "--stage", "--", doc.name).stdout.startswith("100755 ")
    assert doc.read_bytes() == original
    assert run_git(repo, "status", "--porcelain").stdout == ""


def test_merge_preserves_newly_excluded_heading_and_local_paragraph(tmp_path: Path) -> None:
    repo = tmp_path
    init_repo(repo)
    run_git(repo, "config", "core.autocrlf", "false")
    run_git(repo, "config", "merge.renormalize", "false")
    run_yamark(repo, "git-filter", "setup")
    doc = repo / "doc.md"
    base = b"# Base\n\nContext.\n\nOriginal ending.\n"
    doc.write_bytes(base)
    run_git(repo, "add", "doc.md")
    run_git(repo, "commit", "-qm", "base")

    run_git(repo, "checkout", "-qb", "incoming")
    (repo / "yamark.toml").write_bytes(b"[format]\nexclude = ['doc.md']\n")
    incoming = base.replace(b"# Base", b"#    Keep")
    doc.write_bytes(incoming)
    run_git(repo, "add", "doc.md", "yamark.toml")
    run_git(repo, "commit", "-qm", "exclude the heading")
    assert run_git(repo, "show", "HEAD:doc.md").stdout == incoming.decode()

    run_git(repo, "checkout", "-q", "main")
    doc.write_bytes(base.replace(b"Original ending.", b"Local ending."))
    run_git(repo, "add", "doc.md")
    run_git(repo, "commit", "-qm", "edit the ending")
    run_git(repo, "merge", "--no-edit", "incoming")
    merged = incoming.replace(b"Original ending.", b"Local ending.")
    assert run_git(repo, "show", "HEAD:doc.md").stdout == merged.decode()
    assert doc.read_bytes() == merged
    assert run_git(repo, "status", "--porcelain").stdout == ""


@pytest.mark.parametrize("sparse", [False, True], ids=["modify-delete", "sparse"])
def test_merge_preserves_bytes_when_the_worktree_cannot_identify_settings(
    tmp_path: Path, sparse: bool,
) -> None:
    repo = tmp_path
    init_repo(repo)
    run_git(repo, "config", "commit.gpgSign", "false")
    run_git(repo, "config", "core.hooksPath", ".git/no-hooks")
    run_git(repo, "config", "core.autocrlf", "false")
    run_git(repo, "config", "merge.renormalize", "false")
    config, doc = repo / "yamark.toml", repo / "doc.md"
    incoming = b"#   Keep\n"
    exclusion = b"[format]\nexclude = ['doc.md']\n"
    if not sparse:
        config.write_bytes(exclusion)
        run_git(repo, "add", "-f", "--", config.name)
    doc.write_bytes(b"# Base\n")
    run_git(repo, "add", "-f", "--", doc.name)
    run_git(repo, "commit", "-qm", "base")
    run_git(repo, "checkout", "-qb", "incoming")
    if sparse:
        config.write_bytes(exclusion)
        run_git(repo, "add", "-f", "--", config.name)
    else:
        run_git(repo, "rm", "--", config.name)
    doc.write_bytes(incoming)
    run_git(repo, "add", "-u")
    run_git(repo, "commit", "-qm", "incoming document")
    run_git(repo, "checkout", "-q", "main")
    if sparse:
        run_git(repo, "commit", "--allow-empty", "-qm", "diverge")
        run_git(repo, "sparse-checkout", "set", "--no-cone", "/doc.md")
        assert not config.exists()
    else:
        config.write_bytes(b"[format]\nexclude = ['other.md']\n")
        run_git(repo, "add", "-u")
        run_git(repo, "commit", "-qm", "modify settings on the other side")
    run_yamark(repo, "git-filter", "setup")
    merge = subprocess.run(["git", "merge", "--no-edit", "incoming"], cwd=repo, capture_output=True)
    assert merge.returncode == (0 if sparse else 1), merge.stderr
    if sparse:
        assert not config.exists()
        assert run_git(repo, "show", ":yamark.toml").stdout == exclusion.decode()
    else:
        assert run_git(repo, "ls-files", "--unmerged", "--", config.name).stdout
        assert config.read_bytes() == b"[format]\nexclude = ['other.md']\n"
    assert run_git(repo, "show", ":doc.md").stdout == incoming.decode()
    assert doc.read_bytes() == incoming


def test_git_filter_setup_configures_current_repo_for_specific_path() -> None:
    with TemporaryDirectory(prefix="yamark-pytest-git-") as temp:
        repo = Path(temp)
        path = "content/blog/deep-learning-with-r-3e/index.md"

        run_git(repo, "init")
        target = repo / path
        target.parent.mkdir(parents=True)
        target.write_text("First sentence. Second sentence?\n", encoding="utf-8")

        setup = run_yamark(repo, "git-filter", "setup", path)
        run_yamark(repo, "git-filter", "setup", path)

        for term in [
            "Configured yamark Git filter",
            "git add --renormalize .",
            "yamark git-filter teardown",
            "git -c filter.yamark-md.clean=cat add <path>",
            "NEWS.md -filter",
            "yamark format --wrap 72 NEWS.md",
        ]:
            assert term in setup.stdout

        attributes = (repo / ".git/info/attributes").read_text(encoding="utf-8")
        assert attributes == f"{path} filter=yamark-md\n"
        assert run_git(repo, "config", "filter.yamark-md.required").stdout == "true\n"
        local_keys = run_git(repo, "config", "--local", "--name-only", "--list")
        assert "merge.renormalize" not in local_keys.stdout.splitlines()
        assert (
            "git-filter clean --stdin-filename %f"
            in run_git(repo, "config", "filter.yamark-md.clean").stdout
        )
        assert (
            "git-filter smudge --stdin-filename %f --markdown-wrap-at-column 72"
            in run_git(repo, "config", "filter.yamark-md.smudge").stdout
        )
        assert (
            run_git(repo, "check-attr", "filter", "--", path).stdout
            == f"{path}: filter: yamark-md\n"
        )

        run_git(repo, "add", path)
        assert run_git(repo, "show", f":{path}").stdout == (
            "First sentence.\nSecond sentence?\n"
        )


def test_git_filter_teardown_removes_local_setup() -> None:
    with TemporaryDirectory(prefix="yamark-pytest-git-") as temp:
        repo = Path(temp)
        path = "content/blog/post/index.md"

        run_git(repo, "init")
        run_git(repo, "config", "merge.renormalize", "false")
        target = repo / path
        target.parent.mkdir(parents=True)
        target.write_text("First sentence. Second sentence?\n", encoding="utf-8")

        run_yamark(repo, "git-filter", "setup", path)
        attributes_path = repo / ".git/info/attributes"
        with attributes_path.open("a", encoding="utf-8") as attributes:
            attributes.write("NEWS.md -filter\n")
            attributes.write("manual.md filter=yamark-md diff=markdown\n")

        result = run_yamark(repo, "git-filter", "teardown")

        assert "Removed yamark Git filter setup" in result.stdout
        assert "Unset 4 local Git config value(s)" in result.stdout
        assert run_git(repo, "config", "--local", "merge.renormalize").stdout == "false\n"
        assert "Removed 1 yamark attribute pattern(s)" in result.stdout
        assert attributes_path.read_text(encoding="utf-8") == (
            "NEWS.md -filter\n"
            "manual.md filter=yamark-md diff=markdown\n"
        )
        assert (
            run_git(repo, "check-attr", "filter", "--", path).stdout
            == f"{path}: filter: unspecified\n"
        )

        for key in [
            "filter.yamark-md.clean",
            "filter.yamark-md.smudge",
            "filter.yamark-md.process",
            "filter.yamark-md.required",
        ]:
            missing = subprocess.run(
                ["git", "config", "--local", "--get", key],
                cwd=repo,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                check=False,
                text=True,
            )
            assert missing.returncode == 1


def test_git_filter_setup_uses_default_markdown_patterns_for_repo_arg() -> None:
    with TemporaryDirectory(prefix="yamark-pytest-git-") as temp:
        cwd = Path(temp)
        repo = cwd / "repo"
        path = "post.rmd"

        repo.mkdir()
        run_git(repo, "init")
        (repo / path).write_text("First sentence. Second sentence?\n", encoding="utf-8")

        run_yamark(cwd, "git-filter", "setup", "--repo", os.fspath(repo))

        assert (repo / ".git/info/attributes").read_text(encoding="utf-8") == (
            "*.md filter=yamark-md\n"
            "*.qmd filter=yamark-md\n"
            "*.Rmd filter=yamark-md\n"
            "*.rmd filter=yamark-md\n"
        )
        assert (
            run_git(repo, "check-attr", "filter", "--", path).stdout
            == f"{path}: filter: yamark-md\n"
        )

        run_git(repo, "add", path)
        assert run_git(repo, "show", f":{path}").stdout == (
            "First sentence.\nSecond sentence?\n"
        )


@pytest.mark.skipif(os.name != "posix", reason="POSIX executable shim for Git checkpoint")
def test_single_file_smudge_limits_index_records(tmp_path: Path) -> None:
    repo = tmp_path / "repo"
    (repo / "docs").mkdir(parents=True)
    init_repo(repo)
    (repo / "docs/post.md").write_bytes(b"First sentence.\nSecond sentence?\n")
    (repo / "docs/unrelated.md").write_bytes(b"Unrelated\n")
    (repo / "unrelated.txt").write_bytes(b"Unrelated\n")
    run_git(repo, "add", "-f", "--", "docs/post.md", "docs/unrelated.md", "unrelated.txt")
    run_yamark(repo, "git-filter", "setup")
    git = shutil.which("git")
    assert git is not None
    records = tmp_path / "index-records"
    shim = tmp_path / "git"
    shim.write_text(
        """#!/bin/sh
case " $* " in
    *' diff-index --cached '*|*' ls-files '*)
        "$REAL_GIT" "$@" >"$INDEX_RECORDS.query" || exit $?
        cat "$INDEX_RECORDS.query" >>"$INDEX_RECORDS"
        cat "$INDEX_RECORDS.query" ;;
    *) exec "$REAL_GIT" "$@" ;;
esac
"""
    )
    shim.chmod(0o700)
    run_git(
        repo, "config", "filter.yamark-md.process",
        'PATH="$SHIM_DIR:$PATH" exec "$YAMARK_BIN" git-filter process',
    )
    output = subprocess.run(
        [git, "cat-file", "--filters", ":docs/post.md"],
        cwd=repo,
        env={**os.environ, "REAL_GIT": git, "INDEX_RECORDS": str(records), "SHIM_DIR": str(tmp_path)},
        capture_output=True,
        check=True,
    )
    assert output.stdout == b"First sentence. Second sentence?\n"
    fields = records.read_bytes().split(b"\0")
    assert b"docs/post.md" in fields
    assert b"unrelated.txt" not in fields
    assert b"docs/unrelated.md" not in fields


@pytest.mark.skipif(os.name != "posix", reason="POSIX executable shim for Git checkpoint")
@pytest.mark.parametrize("index_change", ["stage-after-read", "swap-during-read"])
def test_smudge_preserves_the_index_snapshot(tmp_path: Path, index_change: str) -> None:
    repo = tmp_path / "repo"
    (repo / "docs").mkdir(parents=True)
    init_repo(repo)
    run_git(repo, "config", "core.autocrlf", "false")
    run_git(repo, "config", "core.hooksPath", ".git/no-hooks")
    (repo / "yamark.toml").write_text("[format]\nexclude = ['other.md']\n")
    personal = "[format]\nexclude = ['NEWS.md']\n"
    (repo / "docs/yamark.toml").write_text(personal)
    (repo / "docs/NEWS.md").write_bytes(b"#   Keep\n")
    run_git(repo, "add", "-f", "--", "yamark.toml", "docs/NEWS.md")
    run_yamark(repo, "git-filter", "setup")

    if index_change == "swap-during-read":
        # Only this replacement index tracks a nested config that includes NEWS.md.
        replacement = tmp_path / "replacement"
        shutil.copyfile(repo / ".git/index", replacement)
        oid = run_git(repo, "rev-parse", ":yamark.toml").stdout.strip()
        subprocess.run(
            ["git", "update-index", "--add", "--cacheinfo", "100644", oid, "docs/yamark.toml"],
            cwd=repo, env={**os.environ, "GIT_INDEX_FILE": str(replacement)}, check=True,
        )

    shim = tmp_path / "git"
    shim.write_text(
        """#!/bin/sh
case " $* " in
    *' ls-files --stage '*|*' diff-index --cached '*)
        if test "$INDEX_CHANGE" = swap-during-read; then
            touch "$SHIM_DIR/observed"
            mv .git/index "$SHIM_DIR/original" && cp "$SHIM_DIR/replacement" .git/index || exit 1
            "$REAL_GIT" "$@"
            status=$?
            mv "$SHIM_DIR/original" .git/index || exit 1
            exit $status
        fi
        # Stage once after the captured read. Git add may run clean, which
        # reads the index again while Git holds its lock.
        mkdir "$SHIM_DIR/observed" 2>/dev/null || exec "$REAL_GIT" "$@"
        "$REAL_GIT" "$@" || exit $?
        unset GIT_INDEX_FILE
        exec "$REAL_GIT" add -f -- docs/yamark.toml ;;
esac
exec "$REAL_GIT" "$@"
"""
    )
    shim.chmod(0o700)
    run_git(
        repo, "config", "filter.yamark-md.process",
        'PATH="$SHIM_DIR:$PATH" exec "$YAMARK_BIN" git-filter process',
    )
    git = shutil.which("git")
    assert git is not None
    oid = run_git(repo, "rev-parse", ":docs/NEWS.md").stdout.strip()
    result = subprocess.run(
        [git, "cat-file", "--batch=%(objecttype)", "--filters"],
        cwd=repo,
        env={**os.environ, "REAL_GIT": git, "SHIM_DIR": str(tmp_path), "INDEX_CHANGE": index_change},
        input=f"{oid} docs/NEWS.md\n".encode() * 2,
        capture_output=True,
    )
    assert result.returncode == 0, result.stderr.decode(errors="replace")
    assert (tmp_path / "observed").exists()
    if index_change == "stage-after-read":
        assert run_git(repo, "show", ":docs/yamark.toml").stdout == personal
    else:
        assert run_git(repo, "ls-files", "--", "docs/yamark.toml").stdout == ""
    assert result.stdout == b"blob\n#   Keep\n\n" * 2


def test_git_filter_clean_integrates_with_git_index_and_diff() -> None:
    with TemporaryDirectory(prefix="yamark-pytest-git-") as temp:
        repo = Path(temp)
        yamark = shlex.quote(os.environ["YAMARK_BIN"])

        run_git(repo, "init")
        run_git(
            repo,
            "config",
            "filter.yamark-md.clean",
            f"{yamark} git-filter clean --stdin-filename %f",
        )
        run_git(
            repo,
            "config",
            "filter.yamark-md.smudge",
            (
                f"{yamark} git-filter smudge --stdin-filename %f "
                "--markdown-wrap-at-column 72"
            ),
        )
        run_git(repo, "config", "filter.yamark-md.required", "true")
        (repo / ".git/info/attributes").write_text(
            "*.md filter=yamark-md\n",
            encoding="utf-8",
        )

        (repo / "file.md").write_text(
            (
                "Alpha beta gamma delta epsilon zeta eta theta iota kappa lambda. "
                "Second sentence stays here.\n"
            ),
            encoding="utf-8",
        )
        run_git(repo, "add", "file.md")

        index = run_git(repo, "show", ":file.md").stdout
        assert index == (
            "Alpha beta gamma delta epsilon zeta eta theta iota kappa lambda.\n"
            "Second sentence stays here.\n"
        )

        (repo / "file.md").write_text(
            (
                "Alpha beta gamma delta epsilon zeta eta theta iota kappa lambda. "
                "Second sentence changes here.\n"
            ),
            encoding="utf-8",
        )

        diff = run_git(
            repo,
            "-c",
            "diff.external=",
            "diff",
            "--no-ext-diff",
            "--",
            "file.md",
        ).stdout
        assert "-Second sentence stays here.\n+Second sentence changes here." in diff
        assert (
            "-Alpha beta gamma delta epsilon zeta eta theta iota kappa lambda. Second"
            not in diff
        )


def run_yamark(cwd: Path, *args: str) -> subprocess.CompletedProcess[str]:
    result = subprocess.run(
        [os.environ["YAMARK_BIN"], *args],
        cwd=cwd,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
        text=True,
    )
    assert result.returncode == 0, (
        f"yamark {shlex.join(args)} failed with exit code {result.returncode}\n"
        f"stdout:\n{result.stdout}\n"
        f"stderr:\n{result.stderr}"
    )
    return result


def run_yamark_failure(cwd: Path, *args: str) -> subprocess.CompletedProcess[str]:
    result = subprocess.run(
        [os.environ["YAMARK_BIN"], *args],
        cwd=cwd,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
        text=True,
    )
    assert result.returncode != 0, (
        f"yamark {shlex.join(args)} unexpectedly succeeded\n"
        f"stdout:\n{result.stdout}\n"
        f"stderr:\n{result.stderr}"
    )
    return result


def run_git(repo: Path, *args: str) -> subprocess.CompletedProcess[str]:
    result = subprocess.run(
        ["git", *args],
        cwd=repo,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
        text=True,
    )
    assert result.returncode == 0, (
        f"git {shlex.join(args)} failed with exit code {result.returncode}\n"
        f"stdout:\n{result.stdout}\n"
        f"stderr:\n{result.stderr}"
    )
    return result


def init_repo(repo: Path) -> None:
    run_git(repo, "init", "-b", "main")
    configure_git_user(repo)


def configure_git_user(repo: Path) -> None:
    run_git(repo, "config", "user.email", "yamark@example.test")
    run_git(repo, "config", "user.name", "Yamark Test")


def create_origin_with_initial_docs(root: Path) -> Path:
    source = root / "source"
    origin = root / "origin.git"
    path = "docs/post.md"

    source.mkdir()
    init_repo(source)
    target = source / path
    target.parent.mkdir(parents=True)
    target.write_text(
        (
            "Alpha beta gamma delta epsilon zeta eta theta iota kappa "
            "lambda mu nu xi omicron pi rho sigma tau. Second sentence?\n"
        ),
        encoding="utf-8",
    )
    run_git(source, "add", path)
    run_git(source, "commit", "-m", "Initial docs")
    run_git(root, "clone", "--bare", os.fspath(source), os.fspath(origin))
    return origin
