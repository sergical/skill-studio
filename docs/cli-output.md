# CLI text output

Rules for what a command prints without `--json`. People read it in a
terminal, and agents read it in a pipe: both get the same words. Scripts use
`--json`, whose shape is in
[Headless performance](spec-headless-performance-observability.md).

The code every command shares is in [`text.rs`](../apps/cli/src/text.rs).

1. **The answer comes first.** Line 1 says what was found, with a count:
   `4 skills broken, 78 to look at. Checked 558 skills.` Nothing to do is an
   answer too: `No updates.`
2. **One row per thing to act on.** Group rows that say the same thing, such
   as one problem in 60 projects. Order by what matters most, not by name.
3. **Ten rows, then how to get the rest.** A list stops after 10 rows and
   says `and 68 more:` with the command that prints them. `--limit N` works
   in text and in JSON.
4. **End with the next command.** Print it whole, with real names in it, so
   it can be copied. Only suggest a command that does what the line says.
   Someone who started with `npx` gets `npx` commands.
5. **Details on request.** Paths, ids and evidence appear when the user names
   one skill: `diagnose --skill motion`, `conflicts motion`.
6. **Words from the app.** Use the names in
   [DESIGN.md](../apps/desktop/DESIGN.md): agents by their own names, Global
   and projects, `~` for the home folder. No internal ids, enum names or
   booleans.
7. **Results on stdout, everything else on stderr.** Warnings, errors and
   progress go to stderr, so a pipe gets only the answer.
8. **Color never carries meaning alone.** Color is off in a pipe, with
   `NO_COLOR` and with `TERM=dumb`; `CLICOLOR_FORCE=1` turns it on.

Sources: [Command Line Interface Guidelines](https://clig.dev), the GitHub
CLI, and Anthropic's
[Writing tools for agents](https://www.anthropic.com/engineering/writing-tools-for-agents).
