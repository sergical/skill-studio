# Measuring a domain-based Browse detail request

The fixture serves one documented skill from a local Worker. Use the same fixture on the base and the change. Each run opens the skill five times.

## Worker

Save the following as a temporary TypeScript file and run it with Bun from the repository root.

```ts
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
const { createSkillsProxyApp } = await import(
  pathToFileURL(resolve("apps/server/src/skills-proxy-app.ts")).href
);
const id = "mintlify.com/mintlify";
const skill = {
  id,
  slug: "mintlify",
  source: "mintlify.com",
  hash: "fixture",
  installs: 1,
  files: [{ path: "SKILL.md", contents: "Documentation skill." }],
};
const requests: string[] = [];
const fetch = async (url: string) => {
  requests.push(url);
  return Response.json(skill);
};
const app = createSkillsProxyApp({ apiKey: "fixture", fetch });
for (let run = 0; run < 5; run++) {
  const start = performance.now();
  const response = await app.request("http://localhost/api/v1/skills/" + id);
  const body = await response.text();
  console.log(
    JSON.stringify({
      ms: performance.now() - start,
      status: response.status,
      bytes: Buffer.byteLength(body),
      upstream: requests.at(-1),
      body,
    }),
  );
}
```

## Native desktop client

Start this loopback server in the repository root with Bun. Set `C286_DOMAIN_PORT_FILE` to a temporary filename and read its assigned port after startup.

```ts
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
const { createSkillsProxyApp } = await import(
  pathToFileURL(resolve("apps/server/src/skills-proxy-app.ts")).href
);
const id = "mintlify.com/mintlify";
const app = createSkillsProxyApp({
  apiKey: "fixture",
  fetch: async (url: string) => {
    if (url !== "https://skills.sh/api/v1/skills/" + id)
      return new Response("Missing fixture", { status: 404 });
    return Response.json({
      id,
      slug: "mintlify",
      source: "mintlify.com",
      hash: "fixture",
      installs: 1,
      files: [{ path: "SKILL.md", contents: "Documentation skill." }],
    });
  },
});
const server = Bun.serve({ port: 0, hostname: "127.0.0.1", fetch: app.fetch });
await Bun.write(process.env.C286_DOMAIN_PORT_FILE!, String(server.port));
```

Place this probe under `apps/desktop/src-tauri/tests/browse_domain_cost.rs` for the run. Set `C286_DOMAIN_PROXY` to `http://127.0.0.1:<port>/api/v1` and `C286_DOMAIN_MODE` to `before` or `after`. Run `cargo test --workspace --all-features --test browse_domain_cost -- --nocapture`. Stop the server and remove the temporary probe afterward.

```rust
use skill_studio_lib::skills::api::{get_skill_details, SkillsShAccess};

#[tokio::test]
async fn open_a_well_known_skill_through_the_local_catalog() {
    let base_url = std::env::var("C286_DOMAIN_PROXY").unwrap();
    let expect_success = std::env::var("C286_DOMAIN_MODE").unwrap() == "after";
    for _ in 0..5 {
        let start = std::time::Instant::now();
        let result = get_skill_details(&SkillsShAccess::Server { base_url: base_url.clone() }, "mintlify.com/mintlify").await;
        let micros = start.elapsed().as_micros();
        if expect_success {
            let skill = result.unwrap();
            assert_eq!(skill.skill_md.as_deref(), Some("Documentation skill."));
            println!("DOMAIN {micros} OK {}", skill.id);
        } else {
            let reason = result.unwrap_err();
            assert!(reason.contains("400"), "{reason}");
            println!("DOMAIN {micros} {reason}");
        }
    }
}
```

## Desktop WebKit

Run this spec in the desktop e2e suite with WebKit and one worker. Supply `C286_DOMAIN_MODE`, an empty temporary `C286_DOMAIN_OUT` JSONL filename and an optional `C286_DOMAIN_SCREENSHOT` PNG path. The performance probe ends at the first frame showing the detail or the previous error. The screenshot waits for the drawer to finish opening.

```ts
import { appendFileSync } from "node:fs";
import { expect, test } from "@playwright/test";
import { openApp } from "./app-harness";
import { installUiProbe, measure } from "./perf/ui-probe";

test("measure opening a skill from a well-known catalog source", async ({ page, context }) => {
  await installUiProbe(context);
  const expected =
    process.env.C286_DOMAIN_MODE === "before"
      ? "This skill has no skills.sh source."
      : "Documentation skill.";
  for (let i = 0; i < 5; i++) {
    await openApp(page);
    await page.evaluate(() => {
      const tauri = (window as any).__TAURI_INTERNALS__;
      const invoke = tauri.invoke.bind(tauri);
      const skill = {
        id: "mintlify.com/mintlify",
        name: "mintlify",
        installs: 1,
        top_source: "mintlify.com",
        author: null,
        tags: null,
        description: null,
      };
      tauri.invoke = (cmd: string, args?: unknown) => {
        if (cmd === "get_popular_skills")
          return Promise.resolve({ skills: [skill], has_more: false });
        if (cmd === "get_skill_details")
          return Promise.resolve({
            id: skill.id,
            source: skill.top_source,
            slug: "mintlify",
            installs: 1,
            hash: "fixture",
            skill_md: "Documentation skill.",
          });
        return invoke(cmd, args);
      };
    });
    await page.getByRole("navigation").getByRole("button", { name: "Add skill" }).click();
    await page.getByRole("tab", { name: "Browse skills.sh" }).click();
    const card = page.getByRole("button", { name: /mintlify/i }).first();
    const timed = await measure(
      page,
      {
        outcome: (doc: Document, msg: string) =>
          [...doc.querySelectorAll('pre,[role="alert"]')].find((el) => el.textContent === msg) ??
          null,
        arg: expected,
        confirm: page.getByText(expected, { exact: true }),
      },
      () => card.click(),
    );
    if (process.env.C286_DOMAIN_MODE === "after")
      await expect(page.getByRole("link", { name: "mintlify.com" })).toHaveAttribute(
        "href",
        "https://mintlify.com",
      );
    if (i === 4 && process.env.C286_DOMAIN_SCREENSHOT) {
      await page.evaluate(async () => {
        await Promise.allSettled(
          document
            .getAnimations()
            .filter((animation) => Number.isFinite(animation.effect?.getComputedTiming().endTime))
            .map((animation) => animation.finished),
        );
      });
      await expect
        .poll(() =>
          page
            .getByRole("dialog")
            .evaluate((el) =>
              Math.abs(el.getBoundingClientRect().right - document.documentElement.clientWidth),
            ),
        )
        .toBeLessThan(2);
      await page.screenshot({
        path: process.env.C286_DOMAIN_SCREENSHOT,
        scale: "css",
        animations: "disabled",
      });
    }
    appendFileSync(process.env.C286_DOMAIN_OUT!, JSON.stringify(timed) + "\n");
  }
});
```
