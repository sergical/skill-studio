# Marketing homepage

Use the system sans-serif for page copy and monospace for commands. Light and dark use the same typography and layout. Use the named colors in [the site theme](src/SiteTheme.stylex.ts) for page surfaces, dividers, actions and text.

## Type

Choose small text by its job. The sizes below assume the default browser font size. They scale with the reader’s font settings.

| Role                    | Size                           | Use                                                                    |
| ----------------------- | ------------------------------ | ---------------------------------------------------------------------- |
| `siteType.caption`      | 12 px                          | Step numbers, status badges, chart legends                             |
| `siteType.note`         | 13 px                          | Hints, footnotes, supporting data and controls inside compact previews |
| `siteType.label`        | 14 px                          | Control labels, links, short card descriptions                         |
| `siteType.body`         | 16 px                          | Paragraphs, FAQ answers and the paired hero actions                    |
| `siteType.intro`        | 17 px, 16 px on narrow screens | The introduction to a section                                          |
| `siteType.sectionTitle` | 34 px, 32 px on narrow screens | The five main section headings                                         |

The hero headline and the large benchmark and calculator numbers have their own display sizes. The desktop app inside the product showcase uses the app’s typography so readers see the UI they will install.

## Layout

- Put each section in `siteLayout.container` to share the outer edges. Use `homeSectionStyles.title` and `homeSectionStyles.intro` for its heading and introduction. They sit 14 px apart. When the title leads into a control or a link, account for the space already inside its hit target.
- Use `homeSpacing.contentGap` between an introduction and its main content. It gives the content 36 px of space, or 24 px on narrow screens. Use `homeSpacing.sectionGap` between sections. The first section after the supported-agents strip sits closer to the strip.
- Use `homeSectionStyles.columns` for text beside content and `cardColumns` when a section includes an interactive panel. Both take their right-column position from `homeSpacing.contentEdge`. The panels stack at 1000 px to keep the controls usable. Text beside a plain list can stay side by side down to 761 px.
- Use `homeSpacing.panelInset` inside full-size interactive panels. It gives controls 24 px of breathing room, or 20 px on phones. Compact illustrations, table cells and buttons use their own internal padding.

The layout rules live in [HomeSection.stylex.ts](src/home/HomeSection.stylex.ts). The outer container lives in [SiteChrome.tsx](src/SiteChrome.tsx).

### Benchmark

Keep the selected question immediately below its task picker. All three measures answer that question, so group them in one results panel. Put each method and value above its bar to keep the space between columns clear.
