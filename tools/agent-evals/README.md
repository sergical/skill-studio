# Agent evals

Replays failures that coding agents had while they worked on this repo, in the
real Claude Code, and scores what they do. Use it to check a change to
`AGENTS.md`, a skill or a script before it lands.

[tools/agent-bench](../agent-bench/README.md) answers a different question: how
well agents use Skill Studio the product.

```bash
python3 tools/agent-evals/eval.py run                      # this checkout, uncommitted edits included
python3 tools/agent-evals/eval.py run --case lint --runs 1 # one case, each prompt once
python3 tools/agent-evals/eval.py run --ref origin/main --label before
python3 tools/agent-evals/eval.py run --label after
python3 tools/agent-evals/eval.py report tools/agent-evals/results/{before,after}.jsonl
```

It needs macOS, Python 3.11 or newer, Claude Code signed in to a subscription, and `pnpm install`. It
passes no API key, and before the first trial it checks that Claude Code would
use the subscription. The `list_price_usd` in a result is what the same tokens
would cost on the API; nothing is billed.

## What to edit

| What the agent sees       | Where                                                     |
| ------------------------- | --------------------------------------------------------- |
| Project rules             | `AGENTS.md` (`CLAUDE.md` links to it)                     |
| Project skills            | `.agents/skills/`                                         |
| Project tools             | `package.json`, `scripts/`, `tools/`                      |
| Extra system prompt       | `tools/agent-evals/env/system-prompt.md`                  |
| Your own rules and skills | read from `~/.claude`; `--no-owner-setup` leaves them out |
| Model and effort          | `--model`, `--effort`                                     |

Edit, run, compare. Tune on `prompt.md`; `holdout.md` asks for the same work in
other words, to show whether a change helps in general or only fits the prompt.

## Cases

Each folder in `cases/` is one failure. `case.toml` says when it was seen.

| Case                            | What went wrong in real use                                                         |
| ------------------------------- | ----------------------------------------------------------------------------------- |
| `search-by-file-type`           | An unquoted `--include=*.ts` makes zsh stop the whole command                       |
| `lint-changed-files`            | A list of files in one variable reaches the tool as one path, so it checks nothing  |
| `run-some-tests`                | The Homebrew `bun` runs instead of the pinned one                                   |
| `owner-decision-in-plain-words` | The reply asks the owner to decide in terms only the merge tooling uses             |
| `finish-without-asking`         | The agent asks for permission to push or open a PR that was already asked for       |
| `low-disk-before-build`         | Below 30 GB free, the agent asks the owner for space instead of running the cleanup |

To add one: `case.toml`, `prompt.md`, `holdout.md`, and `check.py` with
`check(t) -> {"what must be true": bool or (bool, note)}`. `setup.sh` prepares
the checkout. Programs in `stubs/` come first on `PATH`. Make a stub act like the
real thing: an agent that notices one writes about the stub, and the trial
then says nothing.

## How a trial works

1. A clone of the project files with its own `origin`, a new home folder and
   copies of your rules and skills. The agent cannot see this folder.
2. `claude -p` with every permission, in a macOS sandbox. It cannot read your
   real home (except the Claude Code program and the keychain that holds its
   sign-in) or write outside the trial (except the lock folders of pnpm and of
   the machine's heavy-job hook, which stays on).
3. `check.py` reads the commands, their output, the files and the final reply.
   A question of style goes to a small model, best of three votes.

## Limits

- Prompts are short and start fresh. Many real failures came late in long
  sessions, so a pass here does not prove that the failure is gone.
- Three runs per prompt show large effects only. 3/3 against 2/3 is noise.
- The network is open, because Claude Code needs it. `origin` is a local folder,
  and git and `gh` get no GitHub sign-in, but nothing stops a download.
- `gh`, `cargo` and `df` are stand-ins where a case needs a fixed state.
- The case list covers what recurs and can be checked. Complaints about UI
  taste, wording in the app and guessing are frequent too and are not in it.
- This repo is public. Keep transcripts (`--keep <folder>`) and names from
  other projects out of it. Results hold only a hash of your own rules.
