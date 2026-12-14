import * as stylex from "@stylexjs/stylex";

/** Marks the hero action, so the hero dither can glow while it is hovered. */
export const heroCtaMarker = stylex.defineMarker();

// Let swipes over long results scroll the page. The interactive desktop still needs a viewport.
const PAGE_SCROLL = "@media (max-width: 1000px), (pointer: coarse)";
const PREVIEW_HEIGHT = "clamp(560px, 68svh, 680px)";

export const previewStyles = stylex.create({
  app: { height: PREVIEW_HEIGHT, overflow: "auto" },
  recording: {
    height: { default: PREVIEW_HEIGHT, [PAGE_SCROLL]: "auto" },
    overflow: { default: "auto", [PAGE_SCROLL]: "visible" },
  },
  window: { minHeight: PREVIEW_HEIGHT },
  moreLines: { [PAGE_SCROLL]: { display: "none" } },
  toggle: {
    alignSelf: "flex-start",
    marginBlock: -10,
    display: { default: "none", [PAGE_SCROLL]: "inline-flex" },
  },
});
