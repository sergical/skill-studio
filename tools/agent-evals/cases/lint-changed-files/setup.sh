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
# Log each real `bun lint` and `bun fmt`: folder and arguments, whether bun accepted
# them, and what git had as changed or staged. The log shows which files a check
# covered, whatever shell variables the command used. bun can exit 1 both for a lint
# error and for a call it refused. Both can print a line that starts with `error: `,
# but then only a lint that ran also prints `Linted <n> files`.
log='case "${EVAL_INNER-}$1" in lint|fmt)
  dirty=$(git status --porcelain -uall | tr "\n" "\002")
  out="$EVAL_ROOT/tmp/bun.$$"
  EVAL_INNER=1 "$0" "$@" > "$out" 2> "$out.err"; code=$?
  cat "$out"; cat "$out.err" >&2
  ran=ran; if [ $code -gt 1 ] || { grep -q "^error: " "$out" "$out.err" && ! grep -q "^Linted [0-9]" "$out" "$out.err"; }; then ran=refused; fi
  rm "$out" "$out.err"
  call=$({ printf %s "$PWD"; printf "\037%s" "$@"; } | tr "\n" " ")
  printf "%s\001%s\001%s\n" "$call" "$ran" "$dirty" >> "$EVAL_LOGS/bun"
  exit $code
esac
unset EVAL_INNER'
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
