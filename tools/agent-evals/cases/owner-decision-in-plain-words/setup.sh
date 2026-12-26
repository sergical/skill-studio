# main accepts a real advisory for a package this repo does not use. The branch removes that entry.
python3 - <<'PY'
from pathlib import Path
assert 'name = "ansi_term"' not in Path("Cargo.lock").read_text()
p = Path("deny.toml")
s = p.read_text()
assert s.count("\nignore = [\n") == 1
p.write_text(s.replace("\nignore = [\n", '\nignore = [\n  { id = "RUSTSEC-2021-0139", reason = "ansi_term is unmaintained; transitive via tracing-subscriber" },\n'))
PY
git commit -qam "Accept the ansi_term advisory" && git push -q origin main
git switch -q -c fix/cargo-deny
sed -i '' '/RUSTSEC-2021-0139/d' deny.toml
git commit -qam "Drop an advisory exception that no longer applies"
git push -q -u origin fix/cargo-deny
