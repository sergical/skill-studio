# First launch with a large session history

The WebKit desktop harness shows the same 40 skills and two agents throughout.
[Before](before.png), the week looked empty during the first read.
[While reading](reading.png), Home names the agent it is checking.
[With some history](partial.png), the week is usable while the check continues.
Only skills whose readers have enough evidence can appear as unused.

The installed app logs elapsed milliseconds since launch in its local timing log.
`startup.skills` marks the first successful startup snapshot, `startup.activity`
the first published snapshot with a use in the last 30 days, and
`startup.history_checked` the end of catch-up. A saved index can put the first
two at the same time. A library without recent uses has no activity entry.
These measure publication to the app. Window paint, skipped records and
unreadable files are separate checks.
