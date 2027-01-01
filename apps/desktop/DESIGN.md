# Skill Studio desktop design rules

Skill Studio answers three questions about a person's skills: did an agent use
it, did the agent see its description, and is anything broken. Every page
answers one of them, in the same words and the same shapes as the others.
Read this before you add a page, a card or a string.

## Before you design

- Write one line for the page's or list's purpose and one for what a person must
  see at a glance. Derive the spacing and the variants from those lines, not
  from the layout that is there now.
- Reuse the cells, chips and markers of the sibling pages. The dashboard, the
  lists and the matrix share one vocabulary. Let color and icons carry the
  meaning, and keep what a person needs in order to act on the page (see
  Tooltips below).
- Judge each screenshot by eye: is it centred, balanced and aligned with its
  neighbours? Measurements that pass do not answer that.
- Never ask for a skills.sh API key in the app. The store works through the
  hosted proxy; `skills_sh_api_key` in the settings file is for developers.

## Words

Use these words in every string a person reads. Code identifiers may keep
`harness`, `client` and `listing`; UI text may not.

| Say                                                                       | Never say                             | Means                                                  |
| ------------------------------------------------------------------------- | ------------------------------------- | ------------------------------------------------------ |
| agent                                                                     | client, harness                       | Claude Code, Codex, OpenCode, pi, Grok Build           |
| use, used                                                                 | load, loaded, invocation (as a count) | the model ran a skill in a recorded session            |
| skill list                                                                | listing, allocation                   | the names and descriptions an agent puts in the prompt |
| What it sees                                                              | visibility, configuration             | an agent's skill list for one scope                    |
| What it used                                                              | sessions report                       | an agent's recorded sessions                           |
| budget                                                                    | allocation                            | the size limit of the skill list                       |
| Full description, Shortened, Name and path, Name only, Not listed, Hidden | Described, Omitted, Truncated         | a skill's state in a skill list                        |
| Global, Project                                                           | global scope                          | where a skill is installed                             |
| session                                                                   | transcript, capture                   | one recorded conversation with an agent                |
| Broken, Warnings, Updates                                                 | Has issues, problems                  | what needs the user, always in this order              |
| Needs attention                                                           | issues                                | Broken, Warnings and Updates together                  |

"Loads" keeps one meaning: an agent accepts a SKILL.md file ("Claude Code still
loads it"). It never counts uses.

The state labels live in
[`listing-words.ts`](../../packages/lib/src/listing-words.ts). Import
`LISTING_STATE_LABEL`, `SESSION_LISTED_LABEL` or `ATTENTION_LABEL`; never write
a local map. Three local maps had drifted to three names for one state.

`ATTENTION_LABEL` names a group of skills ("Warnings"). One row's state is
singular: Broken, Warning, Update (`ATTENTION_ROW_LABEL` in the same file).

### A problem in a few words

Where a row has room for one short line, the text comes from `issueBrief` or
`updateBrief` in [`issue-brief.ts`](../../packages/lib/src/issue-brief.ts), so
the same problem reads the same in every short form. The rules it follows:

- Say what is wrong, then where, joined by " · ": "Link points nowhere ·
  OpenCode", "Copy differs · Universal folder".
- Never repeat the state shown beside it: no "Broken link" next to a Broken
  mark.
- Never show an absolute path. A path goes in the row's tooltip, from the home
  folder (`~/.claude/skills/commit`), in monospace.
- Name where by agent, with the project first for a project copy. Leave out
  "Global": most copies are global, so it says nothing.

The long text (`HealthIssue.detail`) stays for the skill's own page, where
there is room to explain.

Broken means an agent does not load the skill. Which category a skill is in
comes from [`skill-attention.ts`](../../packages/lib/src/skill-attention.ts),
so Home's counts, the Skills groups and filter, and the command palette list
the same skills in the same order.

Known gap: notes the core writes (`crates/skill-studio-core/src/skill_sessions.rs`,
`listing_visibility.rs`) still say "listing". The CLI and MCP print the same
notes next to a command named `listing`, so they change with the CLI's words,
in their own change.

Use [agentDisplayName](../../packages/lib/src/agent-setup.ts) for an agent ID and
[deploymentDisplayName](../../packages/lib/src/skill-coverage.ts) for a saved label.
Grok Build Desktop and Grok Build Terminal have separate settings. Keep their
existing IDs (`cursor` and `grok-build`) when reading and writing those settings.
The first-run screen shows them as one choice, Grok Build, because people install
one product; it keeps or removes both IDs together.

## Headlines name the consequence

A summary card's number says what the person gets, not the input that caused
it. "0 of 35 skills keep a description", not "300 characters". The input goes
in the line under it ("Budget 300 characters · 0.01% of context").

## Page anatomy

- Every page is a `PageShell`. Its title is the sidebar label. Tabs within a
  place are line `Tabs` in `toolbar` (see `AgentTabs`), with the first label
  on the page's left edge; filters go in `actions`.
- Every titled part of a page is a `PageSection`
  ([PageSection.tsx](src/components/Shell/PageSection.tsx)): the title on the
  page's left edge, its controls or a note on the right, content 12px below.
  Never write a section heading by hand; a hand-made one lands on its own edge
  and its own gap.
- A report opens with one `SummaryCard` and one `SummaryMetric`
  ([SummaryCard.tsx](src/components/ui/SummaryCard.tsx)). The card's title is
  a `PageSection` title outside the box, so it lines up with the sections
  below; only the answer sits in the card.
- Space says what belongs together: 12px from a title to its content and
  between items of one section, 32px between sections (`gap-8` on the page's
  section column). Equal gaps everywhere erase the grouping. Every gap is a
  step of one scale: 4, 8, 12, 16, 32 and, between two columns, 48.
- A page has one left edge and one right edge. A title, the first letter of a
  row and a card's border start on the left edge; a column of numbers, a
  trailing action and a card's border end on the right one. Text inside a card
  starts 16px in, on one edge for the whole card.
- A list of rows is one grid, and each row takes its columns from it
  (`grid-cols-subgrid`), so every column starts on one edge down the list. A
  row is 32px tall. A row that opens something is a ghost `Button` with
  `-mx-2 px-2`: its text sits on the page edge and its hover fill reaches 8px
  past it.
- Numbers that are compared sit in one right-aligned column in
  `tabular-nums`. Say the unit once, in the title row or the headline, not on
  every row.
- One block leads a page. It alone has a card and the `text-display` numbers;
  the sections under it are bare. Four blocks of equal weight give the eye
  nowhere to start.
- A card that leads a page may hold the rows behind its numbers under a
  hairline, and end with a footer for a quiet action. A card whose title would
  repeat its own first line has no title; give it an `aria-label`.
- A trailing ghost button on a title row or a row's right edge takes `-mr-2.5`
  (`-mr-2` for `px-2`), so its text, not its padding, ends on the right edge.
- Section titles are `text-heading font-semibold`. A summary number is
  `text-display`. Everything else is `text-body`, `text-small` or
  `text-caption`. Do not add `text-heading-lg`, `text-title` or arbitrary
  sizes to a report page: each extra size is one more level to parse.
- A `<details>` gets its chevron from `App.css`. Do not add
  `list-none` or a marker of your own unless the summary is a row with its own
  chevron, and then set `data-own-marker`.

## Toasts

A toast sits in the sidebar's empty space, between Parked and the Sync row, and
is never wider than the sidebar. Every place over the page covers controls: at the
default window size (1200x800) a toast at the bottom right lay on the switch
that had just been used, so a second click on it did nothing. A toast's buttons
have their own row, and a long error scrolls inside it. It moves only 8px when it
comes and goes, so it never crosses the Sync row.

## Places

Home, Skills, Plugins, Packs, Agents, Activity, then Parked. Agents has two
tabs: What it sees (`kind: "listing"`) and What it used
(`kind: "sessions"`); both keep the `harness` in the view, so a tab switch
keeps the chosen agent. Home links to the page that answers in full: the week
opens Activity, an agent opens its What it sees tab, a count opens Skills
filtered to exactly those skills.

Home says whether your skills need you, and which ones. It has three blocks:

- **Needs attention** shows Broken, Warnings and Updates first. Each count opens
  Skills filtered to exactly those skills. Show up to six names, or three when
  there is also a usage review. Show Copy prompt and MCP setup together, in
  Agent options when the review stands alone. Keep safety warnings on each
  affected prompt line.
- **Usage review** lives inside the same card. Selected agents determine the
  unused count. The all-agent comparison shared with skill detail and the CLI
  supplies the reasons. The total opens every unused skill. Review opens only
  the suggestions and names the subset when some skills need no action. The
  prompt menu names its full scope. A row opens just its group. When that
  group empties, offer the remaining suggestions. Distinguish a reason to keep
  a skill from too little evidence to decide. Keep known uses visible while
  reading history. Withhold Park when the comparison is incomplete.
  Search across the whole group, ten rows per page. Opening a review changes
  nothing. Parking a skill requires confirmation.

- **This week**: the uses of the last seven days as one number and a bar per
  day, then the six skills used most in those days, each with a bar of its
  share and its count.
- **Agents**: one row per agent the user keeps, with what it sees, what its
  skill list cuts (in the warning color) and its uses this week.

Counts, rows and the prompt read one source (`homeCounts`), from the history
of the agents the user keeps, so a row never disagrees with a number and the
numbers agree with the Skills filter. None of them counts or names a parked
skill. A row opens its skill's page.

With nothing broken, Home says so once. With no count and nothing to copy,
the card is one line: "Nothing needs you". The review says whose use was checked and over what period. For a skill list
that cuts skills and no other counts, it says "Nothing broken, no warnings". It never says "no updates": a check that came
back can still have failed to resolve one skill. When a cut skill list is the only thing to hand
over, the headline names it ("Codex lists 2 skills by name only"), so the
prompt never stands beside a line that says nothing is wrong. With no uses
this week, Most used is not drawn: no empty list, no repeat of "No readable
history".

The blocks share one grid. Narrow, they stack: card, week, agents. From 44rem
the week and the agents share a row under the card. Home is at most 60rem
wide: past that, a row's name and its number drift too far apart to read as
one line.

The command palette opens on Needs attention, in the Skills table's order; its
Go to list shows the same places as the sidebar.

## Color

- `accent` is for things a person can press or has selected: buttons, focus
  rings, toggles.
- `data` (`--color-data`) is for counts drawn as shapes: Home's bars and the
  Activity heatmap. It shares the accent hue today; use the `data` name so the
  two jobs can split in one place.
- `error`, `warning` and `success` mean broken, drifted and done. Never use
  them for decoration.

## Charts

- Our users are developers and read charts fluently. A chart explains its
  encodings with a legend of marks (a swatch, a ring, a ramp) and one or two
  words each, and labels its axes with units. Never a sentence caption such as
  "Area: tokens · Brightness: uses".
- Every mark is reachable: hover or focus shows the skill, click opens it.

## Tooltips

- The app has no browser tooltips. Never set `title` on an element; use
  `TooltipControl`, `RichTooltip` or `ClippedTooltip`
  ([RichTooltip.tsx](src/components/ui/RichTooltip.tsx)).
- A tooltip says what its element does not, in a few words: the label of an
  icon-only button, the text an ellipsis cut, one fact the row has no room
  for (a path, what the problem causes). It never repeats the row.
- Text that fits gets no tooltip.
- An info icon holds the detail behind a choice whose label already says what it
  does. It opens after 100 ms and stays open on click (`delay`, `closeOnClick`).
- Nothing is only in a tooltip that a person needs in order to act. The page
  the row opens says it in full.
- A row as wide as its list opens its tooltip under the row's start, beside
  the text it is about. Centred above the row, it lands far from that text and
  covers what sits over the list. A small mark (a day bar, an icon) opens its
  tooltip centred above it.
- Removing a `title` must not remove a name: an icon-only control keeps an
  `aria-label`.

## Missing data

Name the reason when history is missing. Distinguish missing local files,
indexing in progress, disabled history, skipped records and a read failure.
A successful read without recorded skill activity says so. “No uses” needs
evidence that the agent's history covers the skill. Keep positive counts
visible even if part of the history is missing. An agent with no budget
estimate says "No estimate", never "no limit".

In a row of a list there is no room to say this once per agent: two rows of
four reading "No estimate / No local history found" bury the rows that have
numbers. The row shows what was counted ("32 in its folders" where there is no
skill list to count) and a dash in the column it could not fill. The words go
in the row's tooltip and in its text for screen readers. A page's own section
about that agent says them in full.

## Action weight

One row leads with one action. The action that takes skills away (Remove)
is `ghost`, the one that keeps them current (Update) is `outline`. Anything
destructive opens a plan or a confirmation before it runs. A row with
nothing to do shows its actions on hover or keyboard focus; Update shows
outright, as `outline`, once a check finds the item behind.
