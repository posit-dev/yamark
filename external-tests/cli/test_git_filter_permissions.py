"""Permissions on the local files created while checking and joining a filter."""

import os
import shutil
import subprocess
from pathlib import Path

import pytest

from test_git_filter import init_repo, run_git


@pytest.mark.skipif(os.name != "posix", reason="Unix directory access modes")
@pytest.mark.parametrize(("action", "operation"), [("check", "read-tree"), ("join", "checkout")])
def test_filter_uses_private_scratch_directory(
    tmp_path: Path, action: str, operation: str,
) -> None:
    repo = tmp_path / "repo"
    repo.mkdir(mode=0o700)
    init_repo(repo)
    (repo / ".gitattributes").write_text("*.md filter=yamark-md\n")
    (repo / "doc.md").write_bytes(b"# Fixture\n")
    run_git(repo, "add", ".")
    run_git(repo, "commit", "-qm", "fixture")
    if action == "check":
        hooks = repo / "hooks"
        hooks.mkdir()
        hook = hooks / "post-index-change"
        hook.write_text("#!/bin/sh\necho changed >>index-events\n")
        hook.chmod(0o700)
        run_git(repo, "config", "core.hooksPath", "hooks")
    # Observe the directory at the Git invocation that will populate it.
    program = tmp_path / "git"
    program.write_text(
        """#!/usr/bin/env python3
import os, sys
from pathlib import Path

# Git before 2.40 reads committed attributes from a private index.
if 'check-attr' in sys.argv and '-h' in sys.argv:
    print('usage: git check-attr [--cached] [--stdin]', file=sys.stderr)
    sys.exit(129)
if 'read-tree' in sys.argv and 'GIT_INDEX_FILE' in os.environ:
    directory = Path(os.environ['GIT_INDEX_FILE']).parent
    print('read-tree', oct(directory.stat().st_mode & 0o777), file=open(os.environ['MODE_LOG'], 'a'))
for arg in sys.argv:
    if 'checkout-index' in sys.argv and arg.startswith('--prefix='):
        directory = Path(arg.removeprefix('--prefix='))
        print('checkout', oct(directory.stat().st_mode & 0o777), file=open(os.environ['MODE_LOG'], 'a'))
os.execv(os.environ['REAL_GIT'], [os.environ['REAL_GIT'], *sys.argv[1:]])
"""
    )
    program.chmod(0o700)
    real_git = shutil.which("git")
    assert real_git is not None
    log = tmp_path / "modes"
    subprocess.run(
        [os.environ["YAMARK_BIN"], "git-filter", action],
        cwd=repo,
        check=True,
        capture_output=True,
        umask=0o022,
        env={**os.environ, "REAL_GIT": real_git, "MODE_LOG": str(log),
             "PATH": os.pathsep.join([str(tmp_path), os.environ["PATH"]])},
    )
    assert log.read_text().splitlines() == [f"{operation} 0o700"]
    if action == "check":
        assert not (repo / "index-events").exists()


@pytest.mark.skipif(os.name != "posix", reason="Unix file access modes")
@pytest.mark.parametrize("action", ["adopt", "join"])
def test_checkout_preserves_local_file_access(tmp_path: Path, action: str) -> None:
    repo = tmp_path / "repo"
    repo.mkdir()
    init_repo(repo)
    if action == "join":
        (repo / ".gitattributes").write_text("*.md filter=yamark-md\n")
    changed = repo / "changed.md"
    changed.write_bytes(b"First sentence.\nSecond sentence?\n")
    changed.chmod(0o600)
    unchanged = repo / "unchanged.md"
    unchanged.write_bytes(b"# Heading\n")
    unchanged.chmod(0o750)
    run_git(repo, "add", ".")
    run_git(repo, "commit", "-qm", "fixture")

    before = [path.stat() for path in (changed, unchanged)]
    subprocess.run(
        [os.environ["YAMARK_BIN"], "git-filter", action],
        cwd=repo, check=True, capture_output=True, umask=0o022,
    )
    assert changed.read_bytes() == b"First sentence. Second sentence?\n"
    assert unchanged.read_bytes() == b"# Heading\n"
    for path, original in zip((changed, unchanged), before):
        assert path.stat().st_mode == original.st_mode
        assert path.stat().st_ino == original.st_ino
    assert run_git(repo, "diff", "--name-only").stdout == ""


def test_join_preserves_hard_links(tmp_path: Path) -> None:
    repo = tmp_path / "repo"
    repo.mkdir()
    init_repo(repo)
    (repo / ".gitattributes").write_text("*.md filter=yamark-md\n")
    path = repo / "doc.md"
    original = b"First sentence.\nSecond sentence?\n"
    path.write_bytes(original)
    alias = tmp_path / "alias"
    os.link(path, alias)
    run_git(repo, "add", ".")
    run_git(repo, "commit", "-qm", "fixture")
    proc = subprocess.run(
        [os.environ["YAMARK_BIN"], "git-filter", "join"],
        cwd=repo, capture_output=True, text=True,
    )
    assert proc.returncode == 1
    assert "cannot rewrite a file with multiple hard links" in proc.stderr
    assert alias.samefile(path)
    assert alias.read_bytes() == original


@pytest.mark.skipif(os.name != "posix", reason="Unix file access modes")
def test_failed_adoption_restores_local_bytes_and_access(tmp_path: Path) -> None:
    repo = tmp_path / "repo"
    repo.mkdir()
    init_repo(repo)
    original = b"First sentence.\nSecond sentence?\n"
    first = repo / "a.md"
    linked = repo / "z.md"
    for path in (first, linked):
        path.write_bytes(original)
        path.chmod(0o600)
    alias = tmp_path / "z-alias"
    os.link(linked, alias)
    run_git(repo, "add", ".")
    run_git(repo, "commit", "-qm", "fixture")

    proc = subprocess.run(
        [os.environ["YAMARK_BIN"], "git-filter", "adopt"],
        cwd=repo, capture_output=True, text=True, umask=0o022,
    )
    assert proc.returncode == 1
    assert "Rolled back" in proc.stderr
    assert first.read_bytes() == original
    assert first.stat().st_mode & 0o777 == 0o600
    assert alias.samefile(linked)
    assert run_git(repo, "status", "--porcelain").stdout == ""


def test_join_refresh_keeps_staged_ids_and_flags(tmp_path: Path) -> None:
    repo = tmp_path / "repo"
    repo.mkdir()
    init_repo(repo)
    (repo / ".gitattributes").write_text("*.md filter=yamark-md\n")
    for name in ("ordinary.md", "assumed.md", "sparse.txt"):
        (repo / name).write_bytes(b"First sentence.\nSecond sentence?\n")
    run_git(repo, "add", ".")
    run_git(repo, "commit", "-qm", "fixture")
    run_git(repo, "update-index", "--assume-unchanged", "--", "assumed.md")
    run_git(repo, "update-index", "--skip-worktree", "--", "sparse.txt")
    (repo / "sparse.txt").unlink()
    before = run_git(repo, "ls-files", "-v", "--stage").stdout

    subprocess.run(
        [os.environ["YAMARK_BIN"], "git-filter", "join"],
        cwd=repo, check=True, capture_output=True,
    )
    assert run_git(repo, "ls-files", "-v", "--stage").stdout == before
    assert (repo / "assumed.md").read_bytes() == b"First sentence. Second sentence?\n"
    assert not (repo / "sparse.txt").exists()
