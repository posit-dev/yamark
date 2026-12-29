#!/usr/bin/env bash

set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

# A previous focused run must not silently narrow the transcript group.
YAMARK_CASE=yaml cargo test --test cli_cases -- --nocapture
cargo test \
  --test yaml_scan \
  --test yaml_ast \
  --test yaml_planning_contracts \
  --test yaml_policy_invalidation \
  --test yaml_scalar_widths
uv run --no-project --with ruff --with py-yaml12 -- cargo test --test spec_cli yaml

# Use a separate YAML reader for value equality and check the first rerun.
uv run external-tests/run.py --serial \
  --suite cli/test_yaml_semantics.py \
  --suite cli/test_yaml_layout.py
