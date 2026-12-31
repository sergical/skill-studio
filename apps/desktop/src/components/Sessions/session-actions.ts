export const DEFAULT_SESSION_COUNT = 100;

export function supportsSessionActions(harness: string) {
  return harness === "claude-code" || harness === "codex";
}
