#!/usr/bin/env bash
# Run with the built CLI and real npx, using an isolated pack and home.
set -euo pipefail
control=.agents/skills/verify-skill-studio/scripts/control-skill-studio
export SKILL_STUDIO_VERIFY_ROOT
SKILL_STUDIO_VERIFY_ROOT=$(mktemp -d "${TMPDIR:-/tmp}/nightly-skills.XXXXXXXX")
run=$("$control" launch --skills 2)
trap '"$control" cleanup' EXIT
"$control" doctor

# The verification helper records command failure in the .exit evidence.
check_cli() {
  "$control" cli -- "$@"
  local result
  for result in "$run"/evidence/*.exit; do
    if [[ $(cat "$result") != 0 ]]; then
      cat "${result%.exit}.cmd" "${result%.exit}.stderr" >&2
      return 1
    fi
  done
}
# Each agent that loads the skill now and its mode, one `agent mode` per line,
# as an agent reads it over MCP.
readers() {
  "$control" mcp skill "{\"name\":\"$1\"}" | tail -n +2 | python3 -c 'import json, sys
for copy in json.load(sys.stdin)["copies"]:
    for agent, mode in copy["agents"].items(): print(agent, mode)'
}
skill=bench-skill-00
installed="$run/home/.agents/skills/$skill/SKILL.md"
check_cli pack add "$(cat "$run/pack-url")" --skill "$skill"
grep -F 'Revision 0.' "$installed"
# npx omits tracking for loopback git URLs. Seed that fixture's baseline
# before changing its upstream. The public install below checks real tracking.
"$control" track
"$control" bump
check_cli pack list --remote --detail full
python3 - "$run/evidence" "$skill" <<'PYTHON'
import json, sys
from pathlib import Path

report = json.loads(next(Path(sys.argv[1]).glob("*-pack-list.json")).read_text())
rows = [row for pack in report["packs"] for row in pack["skills"]]
assert any(row["name"] == sys.argv[2] and row["behind"] is True for row in rows), rows
PYTHON
check_cli pack update --all
grep -F 'Revision 1.' "$installed"
check_cli park "$skill"
[[ ! -e "$installed" ]]
check_cli unpark "$skill"
grep -F 'Revision 1.' "$installed"
on=$(readers "$skill")
grep -Fx 'codex auto' <<< "$on"
check_cli invocation "$skill" --manual
[[ $(readers "$skill") == "${on//auto/manual}" ]]
check_cli undo
[[ $(readers "$skill") == "$on" ]]
check_cli turn-off "$skill" --agent codex
[[ $(readers "$skill") == "$(grep -v '^codex ' <<< "$on")" ]]
check_cli turn-on "$skill" --agent codex
[[ $(readers "$skill") == "$on" ]]
check_cli remove "$skill"
[[ ! -e "$installed" ]]
check_cli pack add sergical/skill-studio-fixtures --ref v1.1.0 --skill fixture-greeting
[[ -s "$run/home/.agents/skills/fixture-greeting/SKILL.md" ]]
python3 - "$run/home/.agents/.skill-lock.json" "$skill" <<'PY'
import json, sys
from pathlib import Path

rows = json.loads(Path(sys.argv[1]).read_text())["skills"]
assert sys.argv[2] not in rows, rows.keys()
assert rows["fixture-greeting"]["source"] == "sergical/skill-studio-fixtures", rows.keys()
PY
"$control" state
