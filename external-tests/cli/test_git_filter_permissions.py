"""Permissions on the local files created while checking and joining a filter."""

import os
import shutil
import shlex
import subprocess
from pathlib import Path

import pytest

from test_git_filter import configure_git_user, init_repo, run_git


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
if 'check-attr' in sys.argv and any(arg.startswith('--source=') for arg in sys.argv):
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


@pytest.mark.parametrize("action", ["adopt", "join"])
def test_failed_install_preserves_hard_links_and_original_bytes(tmp_path: Path, action: str) -> None:
    repo = tmp_path / "repo"
    repo.mkdir()
    init_repo(repo)
    if action == "join":
        (repo / ".gitattributes").write_text("*.md filter=yamark-md\n")
    original = b"First sentence.\nSecond sentence?\n"
    first = repo / "a.md"
    linked = repo / "z.md"
    for path in (first, linked):
        path.write_bytes(original)
        if os.name == "posix":
            path.chmod(0o600)
    alias = tmp_path / "z-alias"
    os.link(linked, alias)
    run_git(repo, "add", "-f", "--", ".")
    run_git(repo, "commit", "-qm", "fixture")

    proc = subprocess.run(
        [os.environ["YAMARK_BIN"], "git-filter", action],
        cwd=repo, capture_output=True, text=True, umask=0o022 if os.name == "posix" else -1,
    )
    assert proc.returncode == 1
    assert "cannot rewrite a file with multiple hard links" in proc.stderr
    if action == "adopt":
        assert "Rolled back" in proc.stderr
    assert first.read_bytes() == original
    if os.name == "posix":
        assert first.stat().st_mode & 0o777 == 0o600
    assert alias.samefile(linked)
    assert alias.read_bytes() == original
    assert run_git(repo, "status", "--porcelain").stdout == ""


def test_join_refresh_keeps_staged_ids_and_flags(tmp_path: Path) -> None:
    repo = tmp_path / "repo"
    repo.mkdir()
    init_repo(repo)
    (repo / ".gitattributes").write_text("*.md filter=yamark-md\n")
    for name in ("ordinary.md", "assumed.md", "sparse.md"):
        (repo / name).write_bytes(b"First sentence.\nSecond sentence?\n")
    run_git(repo, "add", ".")
    run_git(repo, "commit", "-qm", "fixture")
    run_git(repo, "update-index", "--assume-unchanged", "--", "assumed.md")
    run_git(repo, "update-index", "--skip-worktree", "--", "sparse.md")
    (repo / "sparse.md").unlink()
    before = run_git(repo, "ls-files", "-v", "--stage").stdout

    subprocess.run(
        [os.environ["YAMARK_BIN"], "git-filter", "join"],
        cwd=repo, check=True, capture_output=True,
    )
    assert run_git(repo, "ls-files", "-v", "--stage").stdout == before
    assert (repo / "assumed.md").read_bytes() == b"First sentence. Second sentence?\n"
    assert not (repo / "sparse.md").exists()


@pytest.mark.skipif(os.name != "posix", reason="Unix executable wrapper")
@pytest.mark.parametrize("change", ["blob", "flag"])
@pytest.mark.parametrize(("action", "checkpoint"), [
    ("adopt", "clean-status"), ("adopt", "published"), ("adopt", "staging"),
    ("adopt", "refresh"), ("join", "refresh"),
])
def test_checkout_retains_concurrent_index_change(
    tmp_path: Path, change: str, action: str, checkpoint: str
) -> None:
    repo = tmp_path / "repo"
    repo.mkdir()
    init_repo(repo)
    if action == "join":
        (repo / ".gitattributes").write_text("*.md filter=yamark-md\n")
    run_git(repo, "config", "core.hooksPath", ".git/no-hooks")
    (repo / ".gitignore").write_text("!/.gitattributes\n")
    (repo / "doc.md").write_bytes(b"First sentence.\nSecond sentence?\n")
    (repo / "saved.txt").write_bytes(b"Staged separately\n")
    if checkpoint == "published":
        # Installation would fail on this link if it missed the changed index.
        (repo / ".git" / "doc-link").hardlink_to(repo / "doc.md")
    run_git(repo, "add", "-f", "--", ".gitignore", "doc.md", "saved.txt")
    if action == "join":
        run_git(repo, "add", "-f", "--", ".gitattributes")
    run_git(repo, "commit", "-qm", "fixture")
    oid = run_git(repo, "rev-parse", ":saved.txt").stdout.strip()

    # Release an edit after the initial clean check, after attributes become
    # visible in the live index, during private staging, or during refresh.
    program = tmp_path / "git"
    program.write_text(
        """#!/usr/bin/env python3
import os, subprocess, sys

git = os.environ['REAL_GIT']
staging = 'add' in sys.argv and '--renormalize' in sys.argv
refresh = os.environ.get('GIT_INDEX_FILE') and 'ls-files' in sys.argv and '-v' in sys.argv and '--' not in sys.argv
checkpoint = os.environ['CHECKPOINT']
env = dict(os.environ)
env.pop('GIT_INDEX_FILE', None)
repo = os.environ['TEST_REPO']
published = checkpoint == 'published' and 'checkout-index' in sys.argv
clean_status = checkpoint == 'clean-status' and sys.argv[-2:] == ['status', '--porcelain']
if clean_status or published or (checkpoint == 'staging' and staging) or (checkpoint == 'refresh' and refresh):
    result = subprocess.run([git, *sys.argv[1:]], capture_output=True, check=True)
    if published:
        subprocess.run([git, '-C', repo, 'cat-file', '-e', ':.gitattributes'], env=env, check=True)
    args = (['--cacheinfo', '100644', os.environ['SAVED_OID'], 'doc.md']
            if os.environ['STAGED_CHANGE'] == 'blob' else ['--assume-unchanged', 'doc.md'])
    subprocess.run([git, '-C', repo, 'update-index', *args], env=env, check=True)
    sys.stdout.buffer.write(result.stdout)
else:
    os.execv(git, [git, *sys.argv[1:]])
"""
    )
    program.chmod(0o700)
    real_git = shutil.which("git")
    assert real_git is not None
    proc = subprocess.run(
        [os.environ["YAMARK_BIN"], "git-filter", action],
        cwd=repo, capture_output=True, text=True,
        env={**os.environ, "REAL_GIT": real_git, "TEST_REPO": str(repo),
             "SAVED_OID": oid, "STAGED_CHANGE": change, "CHECKPOINT": checkpoint,
             "PATH": os.pathsep.join([str(tmp_path), os.environ["PATH"]])},
    )
    assert proc.returncode == 1
    if checkpoint == "published":
        assert "index changed during checkout" in proc.stderr
        assert "Adoption remains staged." in proc.stderr
        assert (repo / "doc.md").read_bytes() == b"First sentence.\nSecond sentence?\n"
    else:
        operation = "staging" if checkpoint == "clean-status" else checkpoint
        assert f"index changed during {operation}" in proc.stderr
    if change == "blob":
        assert run_git(repo, "rev-parse", ":doc.md").stdout.strip() == oid
    else:
        assert run_git(repo, "ls-files", "-v", "--", "doc.md").stdout == "h doc.md\n"


@pytest.mark.skipif(os.name != "posix", reason="Unix raw path and permission bits")
@pytest.mark.parametrize(("object_format", "split"), [("sha1", True), ("sha256", False)])
def test_join_refresh_preserves_git_index_variants(
    tmp_path: Path, object_format: str, split: bool,
) -> None:
    repo = tmp_path / "repo"
    repo.mkdir()
    run_git(repo, "init", "--object-format=" + object_format)
    configure_git_user(repo)
    run_git(repo, "config", "core.splitIndex", str(split).lower())
    (repo / ".gitattributes").write_bytes(b"*.md filter=yamark-md\n")
    path = repo / "notes \nü.md"
    path.write_bytes(b"First sentence.\nSecond sentence?\n")
    path.chmod(0o700)
    run_git(repo, "add", ".")
    run_git(repo, "commit", "-qm", "fixture")
    hooks = tmp_path / "hooks"
    hooks.mkdir()
    observer = hooks / "post-index-change"
    observer.write_text(
        '#!/bin/sh\ncase "$GIT_INDEX_FILE" in ""|.git/index|"$ACTUAL_INDEX") ;; '
        '*) printf "%s\\n" "$GIT_INDEX_FILE" >>"$UNEXPECTED_INDEX" ;; esac\n'
    )
    observer.chmod(0o700)
    run_git(repo, "config", "core.hooksPath", str(hooks))
    run_git(repo, "config", "hook.a=b.command", shlex.quote(str(observer)))
    run_git(repo, "config", "hook.a=b.event", "post-index-change")
    unexpected = tmp_path / "unexpected"
    index = repo / ".git/index"
    index.chmod(0o600)
    before = run_git(repo, "ls-files", "-v", "--stage").stdout
    subprocess.run(
        [os.environ["YAMARK_BIN"], "git-filter", "join"],
        cwd=repo, check=True, capture_output=True, umask=0o022,
        env={**os.environ, "ACTUAL_INDEX": str(index), "UNEXPECTED_INDEX": str(unexpected)},
    )
    assert run_git(repo, "ls-files", "-v", "--stage").stdout == before
    assert path.read_bytes() == b"First sentence. Second sentence?\n"
    assert not unexpected.exists()
    assert index.stat().st_mode & 0o777 == 0o600


@pytest.mark.skipif(os.name != "posix", reason="POSIX interrupt and FIFO checkpoint")
def test_interrupted_join_releases_its_index_lock(tmp_path: Path) -> None:
    import signal

    repo = tmp_path / "repo"
    repo.mkdir()
    init_repo(repo)
    (repo / ".gitattributes").write_text("*.md filter=yamark-md\n")
    (repo / "doc.md").write_bytes(b"# Heading\n")
    run_git(repo, "add", "-f", "--", ".")
    run_git(repo, "commit", "-qm", "fixture")
    git = shutil.which("git")
    assert git is not None
    shim = tmp_path / "git"
    shim.write_text("""#!/bin/sh
case " $* " in
  *' checkout-index --prefix='*)
    "$REAL_GIT" "$@" || exit $?
    # Yamark opens the live index to compare it only after it acquires the lock.
    mv .git/index .git/saved-index && mkfifo .git/index || exit 1
    owner=$PPID
    (
      exec 3>.git/index
      mv .git/saved-index .git/index && test -f .git/index.lock || exit 1
      kill -INT "$owner"
      cat .git/index >&3
    ) </dev/null >/dev/null 2>&1 &
    ;;
  *) exec "$REAL_GIT" "$@" ;;
esac
""")
    shim.chmod(0o700)
    result = subprocess.run(
        [os.environ["YAMARK_BIN"], "git-filter", "join"], cwd=repo, capture_output=True,
        env={**os.environ, "REAL_GIT": git, "PATH": os.pathsep.join([str(tmp_path), os.environ["PATH"]])},
        timeout=30,
    )
    assert result.returncode == -signal.SIGINT, result.stderr
    assert not (repo / ".git/index.lock").exists()
    (repo / "doc.md").write_text("# Edited\n")
    run_git(repo, "add", "--", "doc.md")
    assert run_git(repo, "show", ":doc.md").stdout == "# Edited\n"
