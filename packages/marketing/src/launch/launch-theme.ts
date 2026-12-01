// ============================================================================
// Skill Studio - launch video tokens
// Colors come from the desktop app's dark theme (apps/desktop/src/App.css) and
// the marketing site's palette. Scenes import every color and easing here.
// ============================================================================

import { Easing, interpolate } from "remotion";

export const sans =
  '-apple-system, BlinkMacSystemFont, "SF Pro Display", "Inter", "Segoe UI", sans-serif';
export const mono = '"SF Mono", ui-monospace, Menlo, monospace';

export const color = {
  bg: "oklch(0.11 0 0)",
  surface: "oklch(0.155 0.004 285.899)",
  raised: "oklch(0.19 0.004 285.899)",
  line: "rgba(255, 255, 255, 0.1)",
  text: "oklch(0.967 0.001 286.375)",
  muted: "oklch(0.72 0 0)",
  faint: "oklch(0.52 0 0)",
  accent: "oklch(0.668 0.176 293.133)",
  good: "oklch(0.696 0.149 162.48)",
  warn: "oklch(0.769 0.165 70.08)",
  poor: "oklch(0.645 0.208 25.331)",
};

const easeOut = Easing.bezier(0.23, 1, 0.32, 1);
export const easeInOut = Easing.bezier(0.77, 0, 0.175, 1);

/** 0 to 1 between two frames. A start of Infinity means "never". */
export const ramp = (frame: number, from: number, to: number, easing = easeOut) =>
  Number.isFinite(from)
    ? interpolate(frame, [from, to], [0, 1], {
        easing,
        extrapolateLeft: "clamp",
        extrapolateRight: "clamp",
      })
    : 0;

export const mix = (t: number, a: number, b: number) => a + (b - a) * t;
