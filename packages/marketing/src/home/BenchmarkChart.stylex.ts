import * as stylex from "@stylexjs/stylex";
import { siteTokens } from "../SiteTheme.stylex";

export const chartTokens = stylex.defineVars({
  byHand: "#828287",
  saving: "#43dca5",
  grid: "oklch(1 0 0 / .065)",
});

export const lightChartTheme = stylex.createTheme(chartTokens, {
  byHand: "#86868b",
  saving: "#007351",
  grid: "oklch(0 0 0 / .075)",
});

// The pattern identifies the baseline even in a monochrome screenshot.
export const chartBars = stylex.create({
  raw: {
    backgroundColor: chartTokens.byHand,
    backgroundImage:
      "repeating-linear-gradient(120deg, transparent 0 4px, oklch(0 0 0 / .16) 4px 5px)",
  },
  mcp: { backgroundColor: siteTokens.text },
});
