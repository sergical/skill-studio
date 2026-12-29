# Privacy and telemetry

You'll know what Skill Studio reads, what goes online and how to turn telemetry off.

## Local reads

Skill Studio reads skill folders, local install records, agent settings and project and session records. It uses them to find skills and projects, check which agents can load a skill, and report use. The desktop app keeps a local timing log for diagnostics.

## Network requests

- The Skill Store uses Skill Studio's proxy to browse and search skills.sh, or goes directly to skills.sh if configured with a key.
- Feedback sent from Settings, the CLI or an MCP agent goes to Sentry. The section "Feedback you send" below says what it holds.
- Installs, updates, forks and pulls can contact npm and the skill source. The pack upstream check uses Git. The installed-skill update check uses GitHub through `gh`.
- The app and the MCP server download the skills.sh command-line tool from npm once per version, so later installs, updates and removals start sooner. `SKILL_STUDIO_AUTO_UPDATE=0` stops this download.
- Public install-count lookups use GitHub and skills.sh. The app's own update check uses GitHub Releases.
- An MCP client can pass tool results, including local skill names and paths, to its model. The client's data settings apply to that exchange.

## Feedback you send

In Settings, choose **Write feedback** to send a message to the Skill Studio team through Sentry. Only **Send** submits your message. This works with the Telemetry switch off and leaves it off. Setting `SKILL_STUDIO_TELEMETRY=0` disables sending for the whole process, including this form.

The CLI command `skill-studio feedback` and the MCP tool `send_feedback` require telemetry. Agents can send a report without a separate confirmation from Skill Studio. With telemetry off, the CLI refuses and the MCP server hides the tool. These reports include a task summary, the kind of problem, its impact, a description and an optional tool name.

Messages and descriptions can be up to 4,096 characters. Skill Studio replaces your home folder with `~` and redacts email addresses and secrets it recognizes before sending. It adds no name, email or network address. The rest goes through as written, so leave out private names and details.

## Turn off desktop telemetry

On the welcome screen, **Send crash reports, timings and anonymous usage counts** starts on. Switch it off before you select **Continue**. Later, open **Settings** and turn off the **Telemetry** switch. The switch shows the saved setting. Turn it on again in Settings to resume sending reports. The app also stays off when `SKILL_STUDIO_TELEMETRY=0`, `DO_NOT_TRACK=1` or `CI` is set where it starts.

With telemetry enabled, the app sends reports to Sentry. Crash and app-interface error reports carry the app release, error type, code location and scrubbed stack frames. Rust crash reports can also include OS, CPU and runtime details. Performance reports carry timestamps and durations for named app operations, commands and views, along with step timings, status and error codes. Background refresh timings are sampled. Reports also say how many agents you have, and about how many skills and projects: 0, 1, 10, 50, 200 or 500 and up.

The reports leave out skill names and contents, local skill and project paths, session transcripts, user and machine names, command arguments, and free-form error text. Skill Studio sends code filenames and function names to locate errors. The CLI and MCP server send the same reports when no choice is saved. A choice saved in the app, or with `skill-studio telemetry off`, stays off. A CLI or MCP process also stays off when `SKILL_STUDIO_TELEMETRY=0`, `DO_NOT_TRACK=1`, or `CI` is set. The first CLI run that sends prints one line on stderr saying what is sent and how to turn it off. The MCP server says the same in its instructions and does not print that line.

## Usage counts

With telemetry on, the app, the CLI and the MCP server send anonymous usage counts. They say which features are used and whether they worked, whether a person, a script or an agent asked, which agents you have, and whether Skill Studio was used this week. They have no ID and never include skill names, contents, files, paths, project names or prompts.

To see whether people keep using Skill Studio, your Mac remembers the day it was first used and sends how many weeks ago that was: 0, 1, 2, 3, 4 to 7, or 8 and more. A count has no ID, so it does not say which count last week came from the same Mac. The first time a job such as an install works, one count says about how many days that took: 0, 1 to 6, 7 to 27, or 28 and more. The dates stay on your Mac, in `~/.local/share/skill-studio/usage.json`.

No usage count is sent before a notice was shown. If you turned telemetry on before it included usage counts, the app shows a notice and waits for your answer, and the CLI prints its notice again. When an agent runs the CLI, the notice is in the output that the agent gets, and counts start after it. The MCP server sends none until the app or the CLI has shown its notice. Every switch that turns telemetry off turns usage counts off too.

## This website

useskillstudio.com sends page visits, load times and page errors to Sentry. It also counts clicks on the download links and on the buttons that copy a command, a prompt or a code example. It records how the page is used in about one visit out of ten, and in visits where Sentry detects an error while the page is open. A recording hides all text, everything you type and all images. The site sends nothing when your browser asks sites not to track you, through Do Not Track or Global Privacy Control.
