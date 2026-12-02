type PileState = "described" | "name-only" | "hidden";

export const STATE_COLOR = {
  described: "oklch(0.75 0.17 150)",
  "name-only": "oklch(0.8 0.15 80)",
  hidden: "oklch(0.6 0.02 290)",
} as const satisfies Record<PileState, string>;
