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
