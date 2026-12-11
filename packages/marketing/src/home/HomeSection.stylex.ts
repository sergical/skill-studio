import * as stylex from "@stylexjs/stylex";

import { siteTokens, siteType } from "../SiteTheme.stylex";

// Open, and not on its way shut (see disclosure-close.ts).
const OPEN = ":is([open]:not([data-closing]))";
const REDUCED = "@media (prefers-reduced-motion: reduce)";
// A strong ease-out: the content is mostly open in the first third of the time.
const DISCLOSURE_EASE = "cubic-bezier(0.25, 1, 0.5, 1)";

// Set the content edge once. The grids subtract their own gutter to size the left column.
export const homeSpacing = stylex.defineVars({
  sectionGap: { default: "160px", "@media (max-width: 600px)": "104px" },
  contentGap: { default: "44px", "@media (max-width: 760px)": "28px" },
  panelInset: { default: "32px", "@media (max-width: 600px)": "20px" },
  panelStackGap: "24px",
  contentEdge: {
    default: "448px",
    "@media (max-width: 1200px)": "384px",
    "@media (max-width: 1000px)": "292px",
  },
  textGutter: {
    default: "96px",
    "@media (max-width: 1200px)": "72px",
    "@media (max-width: 1000px)": "32px",
  },
  panelGutter: {
    default: "88px",
    "@media (max-width: 1200px)": "48px",
    "@media (max-width: 1000px)": "32px",
  },
});

export const homeSectionStyles = stylex.create({
  section: { paddingTop: homeSpacing.sectionGap },
  columns: {
    alignItems: "start",
    display: "grid",
    columnGap: homeSpacing.textGutter,
    gridTemplateColumns: `calc(${homeSpacing.contentEdge} - ${homeSpacing.textGutter}) minmax(0, 1fr)`,
    "@media (max-width: 760px)": { gridTemplateColumns: "minmax(0, 1fr)" },
  },
  cardColumns: {
    display: "grid",
    gap: homeSpacing.panelGutter,
    gridTemplateColumns: `calc(${homeSpacing.contentEdge} - ${homeSpacing.panelGutter}) minmax(0, 1fr)`,
    "@media (max-width: 1000px)": { gridTemplateColumns: "minmax(0, 1fr)" },
  },
  // Keep an intro close to its title. The larger contentGap separates the next group.
  intro: {
    color: siteTokens.muted,
    fontSize: siteType.intro,
    lineHeight: 1.6,
    margin: 0,
    maxWidth: "58ch",
    textWrap: "pretty",
  },
  // A <details> that opens and closes by height, with a fade and a 4px settle.
  // Put `disclosure` and `stylex.defaultMarker()` on the <details>, wrap what
  // follows the <summary> in `disclosureClip`, put `disclosureChevron` on the
  // icon, and give the <summary> `closeDisclosureWithMotion` as its click
  // handler. The transitions sit on `::details-content`; a browser without it
  // opens and closes at once. The custom properties carry the open state into
  // the pseudo-element and the chevron. Closing is shorter than opening.
  disclosure: {
    "--disclosure-rows": { default: "0fr", [OPEN]: "1fr" },
    "--disclosure-opacity": { default: "0", [OPEN]: "1" },
    "--disclosure-shift": { default: "-4px", [OPEN]: "0px" },
    "--disclosure-time": { default: "200ms", [OPEN]: "280ms" },
    "::details-content": {
      display: "grid",
      gridTemplateRows: "var(--disclosure-rows)",
      opacity: "var(--disclosure-opacity)",
      transform: "translateY(var(--disclosure-shift))",
      transitionBehavior: "allow-discrete",
      transitionDuration: { default: "var(--disclosure-time)", [REDUCED]: "150ms" },
      transitionProperty: {
        default: "grid-template-rows, opacity, transform, content-visibility",
        [REDUCED]: "opacity",
      },
      transitionTimingFunction: DISCLOSURE_EASE,
    },
  },
  // The grid row can shrink to nothing only when its item has no margin or
  // padding, so the content's own spacing goes inside this box.
  disclosureClip: { minHeight: 0, overflow: "hidden" },
  disclosureChevron: {
    flexShrink: 0,
    transform: { default: "none", [stylex.when.ancestor(OPEN)]: "rotate(180deg)" },
    transition: {
      default: `transform var(--disclosure-time) ${DISCLOSURE_EASE}, color 150ms ease`,
      [REDUCED]: "color 150ms ease",
    },
  },
  title: {
    fontSize: siteType.sectionTitle,
    fontWeight: 640,
    lineHeight: 1.08,
    letterSpacing: "-.05em",
    margin: "0 0 14px",
    textWrap: "balance",
  },
  // A rail is the list of choices on the left of an interactive section. Each choice has a
  // 20px mark, the size of the calculator's slider thumb, then a title and a quieter line.
  rail: { display: "flex", flexDirection: "column", gap: 8, position: "relative" },
  railHighlight: {
    backgroundColor: siteTokens.surface,
    borderColor: siteTokens.border,
    borderRadius: 12,
    borderStyle: "solid",
    borderWidth: 1,
    left: 0,
    pointerEvents: "none",
    position: "absolute",
    right: 0,
    top: 0,
  },
  railItem: {
    alignItems: "flex-start",
    backgroundColor: "transparent",
    borderColor: "transparent",
    borderRadius: 12,
    borderStyle: "solid",
    borderWidth: 1,
    color: siteTokens.muted,
    cursor: "pointer",
    display: "flex",
    fontFamily: "inherit",
    gap: 14,
    minHeight: 68,
    padding: "14px 16px",
    position: "relative",
    textAlign: "left",
    transition: "color 150ms ease, transform 150ms cubic-bezier(0.25, 0.46, 0.45, 0.94)",
    "@media (hover: hover) and (pointer: fine)": { ":hover": { color: siteTokens.text } },
    ":active": { transform: "scale(.985)" },
    ":focus-visible": { outline: `2px solid ${siteTokens.muted}`, outlineOffset: 2 },
  },
  railItemOn: { color: siteTokens.text },
  railMark: {
    display: "inline-grid",
    flexShrink: 0,
    height: 20,
    placeItems: "center",
    width: 20,
  },
  railCopy: { display: "flex", flexDirection: "column", gap: 3, minWidth: 0 },
  railTitle: {
    color: "inherit",
    fontSize: siteType.label,
    fontWeight: 620,
    letterSpacing: "-.01em",
    lineHeight: "20px",
  },
  code: {
    fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
  },
  textLink: {
    alignItems: "center",
    color: siteTokens.text,
    display: "inline-flex",
    fontSize: siteType.label,
    fontWeight: 600,
    gap: 6,
    minHeight: 44,
    textDecoration: "none",
    transition: "color 150ms ease",
    "@media (hover: hover) and (pointer: fine)": {
      ":hover": { color: siteTokens.accent },
    },
  },
});
