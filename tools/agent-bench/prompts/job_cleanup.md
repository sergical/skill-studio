You are in a fresh session on a user's computer. The user asks: "What should I clean up in my skills?"

The user's home folder is `{home}`. Below, `~` means that folder. Their projects are under `~/src`.

Rules: read-only. Change no files and no settings. Do not park, remove, fix, install, update, split or set anything.

Find:

- `duplicates`: skills that one agent sees twice, because two copies are installed.
- `broken`: skills whose SKILL.md header is not valid YAML.
- `broken_links`: skill links that point to a folder that does not exist.
- `unused`: skills outside the projects that no agent used in the last 30 days. Leave out the broken skills.

Work as fast as you can while still being correct. Then end your answer with one fenced json block in exactly this shape:
{"duplicates": [""], "broken": [""], "broken_links": [""], "unused": [""],
 "friction": ["each thing that slowed you down or confused you"],
 "missing": ["each tool feature that would have made this easier"]}
Use skill names, not paths.
