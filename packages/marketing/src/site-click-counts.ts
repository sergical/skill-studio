import { DOWNLOAD_INTEL_URL, DOWNLOAD_URL } from "./site-links";

import type { SiteSentrySdk } from "./site-sentry";

/** What a copy button copies, in its `data-copy-count`. The copied text itself is never sent. */
export type CopyCount =
  | "trial_prompt"
  | "cli_demo"
  | "listing"
  | "mcp_setup_prompt"
  | "docs_code"
  | "docs_prompt";

const DOWNLOAD_CHIPS = new Map([
  [DOWNLOAD_URL, "apple_silicon"],
  [DOWNLOAD_INTEL_URL, "intel"],
]);

/** Counts clicks on the download links and copy buttons of this page. */
export function countSiteClicks(metrics: Pick<SiteSentrySdk["metrics"], "count">) {
  document.addEventListener("click", ({ target }) => {
    if (!(target instanceof Element)) return;
    const chip = DOWNLOAD_CHIPS.get(target.closest("a")?.getAttribute("href") ?? "");
    if (chip) metrics.count("skill_studio.site.download", 1, { attributes: { chip } });
    const command = target.closest<HTMLElement>("[data-copy-count]")?.dataset.copyCount;
    if (command) metrics.count("skill_studio.site.copy_command", 1, { attributes: { command } });
  });
}
