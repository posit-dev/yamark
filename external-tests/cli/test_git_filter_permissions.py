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
