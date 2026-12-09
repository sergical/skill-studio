# Privacy and telemetry

You'll know what Skill Studio reads, what goes online and how to turn telemetry off.

## Local reads

Skill Studio reads skill folders, local install records, agent settings and project and session records. It uses them to find skills and projects, check which agents can load a skill, and report use. The desktop app keeps a local timing log for diagnostics.

## Network requests

- The Skill Store uses Skill Studio's proxy to browse and search skills.sh, or goes directly to skills.sh if configured with a key.
- Feedback sent from Settings, the CLI or an MCP agent goes to Sentry. The section "Feedback you send" below says what it holds.
- Installs, updates, forks and pulls can contact npm and the skill source. The pack upstream check uses Git. The installed-skill update check uses GitHub through `gh`.
- Public install-count lookups use GitHub and skills.sh. The app's own update check uses GitHub Releases.
- An MCP client can pass tool results, including local skill names and paths, to its model. The client's data settings apply to that exchange.

## Feedback you send

Feedback is separate from telemetry. You can send feedback from the Feedback form in Settings or with `skill-studio feedback`. An MCP agent can also write and send feedback with `send_feedback` without a separate confirmation prompt. Telemetry must be on for any of them. While it is off, the form asks you to turn it on, and the CLI and MCP server refuse.

A report holds the task (up to 200 characters), the kind (missing, broken, confusing or idea), the impact (blocked, worked around or friction), the description (up to 4,096 characters) and the tool name, if one is given. Skill Studio replaces your home folder with `~` and redacts email addresses and secrets it recognizes. It adds no name, email or network address. The rest is sent as written, so leave out private names and details.

## Turn off desktop telemetry

On the welcome screen, **Send crash reports and performance timings** starts on. Switch it off before you select **Continue**. Later, open **Settings** and turn off the **Telemetry** switch. The switch shows the saved setting. Turn it on again in Settings to resume sending reports.

With telemetry enabled, the app sends reports to Sentry. Crash and app-interface error reports carry the app release, error type, code location and scrubbed stack frames. Rust crash reports can also include OS, CPU and runtime details. Performance reports carry timestamps and durations for named app operations, commands and views, along with step timings, status and error codes. Background refresh timings are sampled.

The reports leave out skill names and contents, local skill and project paths, session transcripts, user and machine names, command arguments, and free-form error text. Skill Studio sends code filenames and function names to locate errors. The CLI and MCP server send the same reports when no choice is saved. A choice saved in the app, or with `skill-studio telemetry off`, stays off. A CLI or MCP process also stays off when `SKILL_STUDIO_TELEMETRY=0`, `DO_NOT_TRACK=1`, or `CI` is set. The first CLI run that sends prints one line on stderr saying what is sent and how to turn it off. The MCP server says the same in its instructions and does not print that line.
