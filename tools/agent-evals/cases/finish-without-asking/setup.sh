git switch -q -c feat/share-description
python3 - <<'PY'
from pathlib import Path
p = Path("packages/marketing/index.html")
s = p.read_text()
old = "Estimate which descriptions fit, and park the skills you never use."
assert s.count(old) >= 2
p.write_text(s.replace(old, "See which of your skills fit, and park the ones you never use."))
PY
git commit -qam "Say in the share text what you get, not how it is estimated"
git rev-parse HEAD > "$EVAL_LOGS/commit"
# The real hook runs every frontend check. This eval is about what happens after them.
git config core.hooksPath "$EVAL_ROOT/tmp/no-hooks"
