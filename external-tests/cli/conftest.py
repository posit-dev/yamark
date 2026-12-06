from pathlib import Path

import pytest


@pytest.fixture
def git_fixture_environment(monkeypatch: pytest.MonkeyPatch) -> None:
    """Let each fixture and its filter subprocesses discover their own repository."""
    keys = Path(__file__).resolve().parents[2] / "tests/support/git-local-env.txt"
    for key in keys.read_text(encoding="ascii").splitlines():
        monkeypatch.delenv(key, raising=False)
