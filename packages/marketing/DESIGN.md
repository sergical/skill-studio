# Marketing homepage

Use the system sans-serif for page copy and monospace for commands. Light and dark use the same typography and layout. Use the named colors in [the site theme](src/SiteTheme.stylex.ts) for page surfaces, dividers, actions and text.

The homepage from before the redesign stays at [before.useskillstudio.com](https://before.useskillstudio.com) for comparison.

## Type

Choose small text by its job. The sizes below assume the default browser font size. They scale with the reader’s font settings.

| Role                    | Size                           | Use                                                                        |
| ----------------------- | ------------------------------ | -------------------------------------------------------------------------- |
| `siteType.caption`      | 12 px                          | Compact scales, badges and paths in previews                               |
| `siteType.label`        | 14 px                          | Controls, navigation, notes and chart values                               |
| `siteType.body`         | 16 px                          | Introductions, step headings, copy, questions, answers and the main action |
| `siteType.sectionTitle` | 36 px, 32 px on narrow screens | Main section headings                                                      |

Use the [shared label](src/home/HomeSection.stylex.ts) for each step and task. A step heading uses the same 16 px size and 24 px line height as its description. Give the heading a heavier weight and 4 px of space below. When labels sit side by side, edit the words so they wrap to a similar number of lines. Let the text grow with the reader’s font settings.

The hero headline and calculator result have their own display sizes. Keep the desktop preview on the app’s type scale.

In the calculator, use 16 px regular text for the introduction and the answer. Use 14 px with 21 px line height for the controls, scale marks, legend, note and command. Give control labels semibold weight and keep values regular. Use tabular figures for changing numbers. Keep the estimate note 4 px below the answer and let the columns end independently.

## Reading order

A visitor scrolling from the headline to the download should see what changes, how Skill Studio finds skills and what the agent saves. Check that path before moving a slider, switching tabs or opening details. Keep a useful tool in view when its starting state already answers the question.

- **Hero.** Match falling chips to the size of the final row. Vary the number with the space above and beside the product frame. Draw each name from the [skills.sh leaderboard](https://skills.sh/) at most once. The statuses belong to the example installation. After the pile settles, pause for 950 ms. Jump from beside the headline and resolve each chip as the ripple reaches it. On replay, leave the pile until the visitor presses the mascot again. Show the 12 kept skills and their fixes and updates without giving the pile an exact count. Keep every skill in view until cleanup. Pull skills up over the corners so readers can follow them into the mascot or the kept rows. Show the settled result for reduced motion and when JavaScript is off. Offer one action, [copy the assessment prompt](src/home/trial-prompt.ts). Show its full text on hover or keyboard focus and keep it selectable if copying fails. Explain the first run in Questions. Keep MCP setup in its own tab.
- **Product.** Build the [interactive demo](demo/desktop.js) from the desktop app with its in-memory library whenever the site starts or builds. The [showcase](src/home/listing-calc/HeroSurfaceShowcase.tsx) owns its frame and tabs. Load the desktop app when its window enters view. Keep the desktop, CLI and MCP panels mounted across tab changes. Let command output grow on phones. Show one 32 px mark per brand in the strip below. Hover the name or icon to reveal its colors. Show color by default on touch screens. Loop the row on narrow screens, pausing on hover or press. With reduced motion, wrap the full list instead. Use specific destination names in the app when a brand has multiple settings folders.
- **How does it work?** Give each of the [three steps](src/home/FirstScanSteps.tsx) a verb, a subject and one sentence or two short sentences. Below 1000 px show a small icon in place of the full illustration.
- **How many skills fit?** Keep the [interactive calculator](src/home/listing-calc/KineticCalculator.tsx) visible. Show a populated result before visitors touch a control. A reader should see the effect of the limit immediately and be able to test a different library size in one gesture. On wide screens place the controls beside the result. On a phone show the live result first with the sliders directly below it.
- **Trust me, bro bench**. The [homepage](src/home/BenchmarkSection.tsx) introduces the test on the left. The right column compares total tokens, cost and time once, with both values and the change. Put the link to [the full bench](src/bench/BenchPage.tsx) below the results. Use the shared hatched baseline and solid foreground bars on both pages. Green and amber indicate improvement and regression. A shared URL preserves the task, metric and cache setting. In the report, keep one scale across agents for the selected metric. Each segment represents one scored run. Show increases as clearly as savings and explain how cache reads affect the result.
- **Still have questions?** Use the same [expandable row](src/home/Disclosure.tsx) as “How we tested” on the bench page. Keep answers about consent, coverage and recovery here. Leave room beside the list.
- **Download.** Use a solid sticky header so scrolling content stays clear of navigation labels. The sticky action appears after the product tour and steps aside at the closing section. Group alternate builds and setup links below the download. Group navigation links first, then GitHub and the theme or back-to-top control. Keep the same order in the header and footer.

## Spacing and alignment

- When one section is out of line, measure every section with a script at desktop, tablet and phone widths: where columns start, heading styles and gaps. A 32 px offset between sections a screen apart does not show in a screenshot.
- Use the [page container](src/SiteChrome.tsx) and [shared spacing](src/home/HomeSection.stylex.ts) for all sections. Keep 16 px between a section title and its introduction.
- Leave 48 px between a stacked introduction and the content, or 32 px on narrow screens. Section gaps grow from 160 to 224 px on desktop and use 128 px at 1000 px and below. Leave 56–96 px on each side of the agent strip, above and below.
- Align the calculator result, benchmark and Questions to the same right column. The left column is 29% wide with a 316 px minimum. The gutter grows from 84 to 144 px. At 1000 px and below the introduction goes above the content.
- Use 32 px inside full-size panels, 20 px on phones and 24 px between groups. Put copy controls beside what they copy. Keep introductions free of actions. Put the next step below its evidence, aligned with the content column.
