# Turn a skill on or off for one agent

You'll have one agent's copy off while the other agents can still load the skill.

Use a shared skill you can write to, or an independent copy for the agent you want to change. A shared copy is one folder read by several agents. Independent copies have their own folders.

## Desktop

Open the skill and find the agent in its locations. Turn that agent off and review the confirmation. For a shared skill in Codex, Claude Code, OpenCode, pi or Grok Build, Skill Studio turns it off in that agent's own settings and moves no files. Turn the switch on again to take it back. Claude Code and OpenCode apply this to every project. The Grok Build app has no such setting: a shared skill goes off in the terminal, Skill Studio says that the app still loads it, and the switch stays on. Select **Turn on in the terminal** to take it back. To turn it off in the app too, turn it off for every agent. A skill that only the app loads cannot go off for Grok Build alone. For an independent copy, you can also park just that location, and turn it on again later. Every change is in **Activity**, where you can undo it.

## Sessions that are already open

After each change, Skill Studio says whether open sessions use it. Claude Code, OpenCode and Codex in a terminal use it from the next message. Restart Codex in other apps. In pi, type `/reload` in the open session. Restart Grok Build when Skill Studio asks for it. A session that already used the skill may keep following it.

## CLI

Replace the name and agent with yours.

```sh
npx -y skill-studio@latest turn-off example-review --agent codex
npx -y skill-studio@latest turn-on example-review --agent codex
```

Add `--dry-run` to see the change first. For Grok Build, the answer says when the app still loads the skill.

```sh
npx -y skill-studio@latest turn-off example-review --agent grok-build --dry-run
```

For a skill that has separate copies, you can also use `park --ref` or `unpark --ref` with the chosen copy's ref.

## MCP

Call `turn_off` with `skills` (names or copy refs from `skill`) and `agent`. It applies at once: the answer lists what moved and, in `kept_by`, the agents that still read the skill, or refuses with the reason. Pass its `undo` handle to `undo` to reverse it, or call `turn_on` with the same skills and agent.

Codex can turn off one skill that came with a plugin, and it stays off when the plugin updates. Claude Code can only turn off a whole plugin: run `claude plugin disable` with the plugin's name, then type `/reload-plugins` in open sessions.

A turn-off of a shared skill leaves the folder in place, so the skill's installer keeps updating it.
