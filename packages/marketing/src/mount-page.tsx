import { StrictMode, type ReactElement } from "react";
import { flushSync } from "react-dom";
import { createRoot, hydrateRoot } from "react-dom/client";
import { bufferEarlyErrors, setUpPageThenStartSiteSentry } from "./site-sentry";
import "./marketing-site.css";

export function mountPage(page: ReactElement) {
  const earlyErrors = bufferEarlyErrors();
  setUpPageThenStartSiteSentry(() => {
    const root = document.getElementById("root");

    if (!root) {
      throw new Error("Marketing site root element is missing");
    }

    const app = <StrictMode>{page}</StrictMode>;
    // Keep the first paint of the homepage. The bench reads its filters from
    // the URL and needs its controls mounted before setupThemeToggle runs.
    if (root.dataset.prerendered) {
      hydrateRoot(root, app);
    } else {
      flushSync(() => createRoot(root).render(app));
    }
  }, earlyErrors);
}
