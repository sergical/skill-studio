import { disposeHighlighter, preloadHighlighter } from "@pierre/diffs";
import { afterAll, beforeAll } from "vitest";
import { diffTheme } from "../../lib/theme";
import { useAppStore } from "../../store/appStore";

/** Closing a repair preview can leave its renderer importing Markdown past Bun's file teardown. */
export function setupMarkdownDiffTests() {
  beforeAll(() =>
    preloadHighlighter({
      langs: ["markdown"],
      themes: [diffTheme(useAppStore.getState().resolvedTheme)],
    }),
  );
  afterAll(() => disposeHighlighter());
}
