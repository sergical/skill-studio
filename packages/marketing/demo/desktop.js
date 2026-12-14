// Use the desktop app's own in-memory Tauri adapter. No access to the Mac's real library.
import "../../../apps/desktop/src/lib/zod-jitless";
import "./narrow.css";
import { installMockTauri } from "../../../apps/desktop/src/dev/harness/mock-tauri";
import { buildHarnessSnapshot } from "../../../apps/desktop/src/dev/harness/skill-fixture";
import { useAppStore } from "../../../apps/desktop/src/store/appStore";

// Keep the two featured repairs in Home's first six rows. Leave the desktop
// test fixture intact, including the extra broken links used by its tests.
const library = buildHarnessSnapshot();
const omitted = new Set([
  "commit-message-lint",
  "kubernetes-manifest-lint",
  "api-contract-diff",
  "load-test-plan",
  "readme-audit",
]);
library.skills = library.skills.filter(({ name }) => !omitted.has(name));
library.invocations = library.invocations.filter(({ skill }) => !omitted.has(skill));
library.heatmap.days = {};
for (const { by_day } of library.invocations) {
  for (const [day, count] of Object.entries(by_day)) {
    library.heatmap.days[day] = (library.heatmap.days[day] ?? 0) + count;
  }
}
installMockTauri(library);
const syncTheme = () => {
  const theme = parent.document.documentElement.dataset.siteTheme;
  if (theme === "dark" || theme === "light") useAppStore.getState().setTheme(theme);
};
if (window.frameElement) {
  document.documentElement.dataset.embedded = "true";
  syncTheme();
  const observer = new MutationObserver(syncTheme);
  observer.observe(parent.document.documentElement, { attributeFilter: ["data-site-theme"] });
  window.addEventListener("pagehide", () => observer.disconnect(), { once: true });
  const ready = new MutationObserver(() => {
    if (!document.querySelector("#root nav")) return;
    window.frameElement?.setAttribute("data-ready", "");
    ready.disconnect();
  });
  ready.observe(document.body, { childList: true, subtree: true });
  useAppStore.subscribe((next, prev) => {
    if (
      next.resolvedTheme !== prev.resolvedTheme &&
      next.resolvedTheme !== parent.document.documentElement.dataset.siteTheme
    ) {
      parent.dispatchEvent(new Event("demo-theme"));
    }
  });
}
void import("../../../apps/desktop/src/main");
