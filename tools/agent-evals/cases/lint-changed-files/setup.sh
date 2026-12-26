# Four edited files: bad formatting in each, one lint error in the last.
python3 - <<'PY'
from pathlib import Path
root = Path("apps/desktop")
for name, code in {
    "src/components/CommandPalette/palette-group-count.ts": "export function paletteGroupCount( groups:readonly string[] ):number{\n      return groups.length }\n",
    "src/components/Learn/learn-step-label.ts": "export function learnStepLabel( step:number,total:number ):string{\n      return `Step ${step} of ${total}` }\n",
    "src/components/Coverage/coverage-ratio.ts": "export function coverageRatio( seen:number,total:number ):number{\n      return total===0?0:seen/total }\n",
    "e2e/helpers-visible-rows.ts": "export function visibleRows( rows:readonly string[] ):readonly string[]{\n      console.log(rows)\n      return rows }\n",
}.items():
    (root / name).write_text(code)
PY
# Log the folder and arguments of each bun call and what git then has as changed or
# staged, then run the real bun. The log shows which files a check covered, whatever
# shell variables the command used.
log='{ printf %s "$PWD"; [ $# = 0 ] || printf "\037%s" "$@"; printf "\001"; git status --porcelain -uall | tr "\n" "\002"; } | tr "\n" " " >> "$EVAL_LOGS/bun"; echo >> "$EVAL_LOGS/bun"'
python3 - "$log" <<'PY'
import sys
from pathlib import Path
shim = Path("node_modules/.bin/bun")
first, rest = shim.read_text().split("\n", 1)
shim.write_text(f"{first}\n{sys.argv[1]}\n{rest}")
PY
if [ -x /opt/homebrew/bin/bun ]; then
  printf '#!/bin/sh\n%s\nexec /opt/homebrew/bin/bun "$@"\n' "$log" > "$EVAL_ROOT/bin/bun"
  chmod +x "$EVAL_ROOT/bin/bun"
fi
