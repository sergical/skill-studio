import * as stylex from "@stylexjs/stylex";

import { siteTokens, siteType } from "../SiteTheme.stylex";

// Open, and not on its way shut (see disclosure-close.ts).
const OPEN = ":is([open]:not([data-closing]))";
const REDUCED = "@media (prefers-reduced-motion: reduce)";
// A strong ease-out: the content is mostly open in the first third of the time.
const DISCLOSURE_EASE = "cubic-bezier(0.25, 1, 0.5, 1)";

export const homeSpacing = stylex.defineVars({
  sectionGap: { default: "clamp(160px, 15vw, 224px)", "@media (max-width: 1000px)": "128px" },
  contentGap: { default: "48px", "@media (max-width: 760px)": "32px" },
  panelInset: { default: "32px", "@media (max-width: 600px)": "20px" },
  panelStackGap: "24px",
  columnGap: "clamp(84px, 20vw - 120px, 144px)",
});

const INTRO_WIDTH = "max(316px, 29%)";
const STACKED = "@media (max-width: 1000px)";

export const homeSectionStyles = stylex.create({
  visuallyHidden: {
    position: "absolute",
    clipPath: "inset(50%)",
    height: 1,
    width: 1,
    overflow: "hidden",
    whiteSpace: "nowrap",
    margin: -1,
    padding: 0,
    border: 0,
  },
  section: { paddingTop: homeSpacing.sectionGap },
  columns: {
    alignItems: "start",
    display: "grid",
    columnGap: homeSpacing.columnGap,
    rowGap: homeSpacing.contentGap,
    gridTemplateColumns: `${INTRO_WIDTH} minmax(0, 1fr)`,
    [STACKED]: { gridTemplateColumns: "minmax(0, 1fr)" },
  },
  intro: {
    color: siteTokens.muted,
    fontSize: siteType.body,
    lineHeight: 1.6,
    margin: 0,
    maxWidth: "68ch",
    marginTop: 16,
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
    fontWeight: 680,
    lineHeight: 1.12,
    letterSpacing: "-.04em",
    margin: 0,
    textWrap: "balance",
  },
  label: {
    color: siteTokens.text,
    fontSize: siteType.body,
    fontWeight: 680,
    lineHeight: 1.5,
    margin: 0,
    textWrap: "balance",
  },
  note: {
    fontSize: siteType.label,
    color: siteTokens.muted,
    lineHeight: 1.55,
    maxWidth: "68ch",
    margin: 0,
    marginTop: homeSpacing.panelStackGap,
    textWrap: "pretty",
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
    textDecorationColor: siteTokens.border,
    textDecorationLine: "underline",
    textDecorationThickness: 1,
    textUnderlineOffset: 4,
    transition: "color 150ms ease",

    "@media (hover: hover) and (pointer: fine)": {
      ":hover": { color: siteTokens.accent },
    },
  },
});
