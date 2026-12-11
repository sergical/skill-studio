# Marketing homepage

Use the system sans-serif for page copy and monospace for commands. Light and dark use the same typography and layout. Use the named colors in [the site theme](src/SiteTheme.stylex.ts) for page surfaces, dividers, actions and text.

## Type

Choose small text by its job. The sizes below assume the default browser font size. They scale with the reader’s font settings.

| Role                    | Size                           | Use                                                                    |
| ----------------------- | ------------------------------ | ---------------------------------------------------------------------- |
| `siteType.caption`      | 12 px                          | Status badges, chart legends                                           |
| `siteType.note`         | 13 px                          | Hints, footnotes, supporting data and controls inside compact previews |
| `siteType.label`        | 14 px                          | Control labels, links, short card descriptions                         |
| `siteType.body`         | 16 px                          | Paragraphs, card copy, FAQ answers and the hero button                 |
| `siteType.intro`        | 17 px, 16 px on narrow screens | The introduction to a section                                          |
| `siteType.sectionTitle` | 34 px, 32 px on narrow screens | The five main section headings                                         |

The hero headline and the large benchmark and calculator numbers have their own display sizes. The desktop app inside the product showcase uses the app’s typography so readers see the UI they will install. [The demo](src/ProductMock.tsx) copies the app’s pages, labels and order, so a change to one of those pages in the app changes the demo too. Its counts all come from one list of example skills.

## Layout

- Put each section in `siteLayout.container` to share the outer edges. Use `homeSectionStyles.title` and `homeSectionStyles.intro` for its heading and introduction. They sit 14 px apart. When the title leads into a control or a link, account for the space already inside its hit target.
- Use `homeSpacing.contentGap` between an introduction and its main content. It gives the content 44 px of space, or 28 px on narrow screens. Use `homeSpacing.sectionGap`, 160 px or 104 px on narrow screens, between sections. The first section after the supported-agents strip sits closer to the strip.
- Keep a wide gap between a section's left column and its panel: 88 px between a list and its panel and 96 px beside text on wide screens. The strip shows only the agent logos and names; it needs no label.
- Use `homeSectionStyles.columns` for text beside content and `cardColumns` when a section includes an interactive panel. Both take their right-column position from `homeSpacing.contentEdge`. The panels stack at 1000 px to keep the controls usable. Text beside a plain list can stay side by side down to 761 px.
- Use `homeSpacing.panelInset` inside full-size interactive panels. It gives controls 32 px of breathing room, or 20 px on phones. Use `homeSpacing.panelStackGap` between the parts inside one. Compact illustrations, table cells and buttons use their own internal padding.

The layout rules live in [HomeSection.stylex.ts](src/home/HomeSection.stylex.ts). The outer container lives in [SiteChrome.tsx](src/SiteChrome.tsx).

### Hero

Give the hero one button: copy the prompt for your agent. Everything else, such as Download and the docs, is a link further down or in the header. The header’s Download button appears once the hero’s button scrolls out of view. The skill pile lands on the top edge of the product window.

### Lists that pick a panel

“Try five example skill problems” and the benchmark both have a list on the left that picks the panel on the right. Both use the shared `rail` styles, so they have the same width, row height, 20 px icons and highlight.

### Benchmark

Each row of the list holds a task and the question it asks. All three measures answer the selected question, so group them in one results panel. Put each method and value above its bar to keep the space between columns clear.
