#!/bin/sh
# Regenerate or check the artifacts used by the CLI, MCP and desktop contract checks.
set -eu
cd "$(dirname "$0")/.."

case "${1:-}" in
  write|check) ;;
  *) echo "usage: $0 write|check" >&2; exit 2 ;;
esac

cargo build --workspace --all-features --bins
schema_dir=crates/skill-studio-core/schema
temp_dir=$(mktemp -d)
trap 'rm -rf "$temp_dir"' 0
target/debug/skill-studio schema --out "$temp_dir"
if [ "$1" = write ]; then
  for file in "$schema_dir"/*.schema.json; do
    [ -f "$temp_dir/${file##*/}" ] || rm -f "$file"
  done
  cp "$temp_dir"/*.schema.json "$schema_dir"/
  pnpm --filter skill-studio run types:generate
  scripts/gate/gate snapshots --update
  export UPDATE_GOLDENS=1
else
  unset UPDATE_GOLDENS
  diff -ru "$schema_dir" "$temp_dir"
  pnpm --filter skill-studio run types:check
  scripts/gate/gate snapshots
fi

cargo test --workspace --all-features --test integration -- scan_golden:: diagnosis_golden::
cargo test --workspace --all-features --test integration -- \
  scan_on_a_clean_fixture_exits_0 diagnose_with_warnings_exits_1

# These contracts compare hand-authored flows and hints to the live adapters.
cargo test --workspace --all-features --test integration -- cli_mcp_parity:: flow_parity::
cargo test --workspace --all-features --test mcp_server tools_list_publishes_hints_and_an_undo_for_every_write
