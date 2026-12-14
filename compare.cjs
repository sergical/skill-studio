/* From the workspace root, run node compare.cjs <before dist> <after dist>. */
const { chromium, webkit, expect } = require(process.cwd() + "/node_modules/@playwright/test");
const fs = require("node:fs"),
  path = require("node:path");
const result = {};
async function test(engine, label, base) {
  const browser = await engine.launch({
    headless: true,
    args: engine === chromium ? ["--mute-audio"] : [],
  });
  try {
    const durations = result[label] || [];
    const run = durations.length;
    {
      const mobile = engine === webkit;
      const p = await browser.newPage({
        colorScheme: "dark",
        reducedMotion: "reduce",
        viewport: mobile ? { width: 390, height: 844 } : { width: 1440, height: 960 },
        ...(mobile
          ? { hasTouch: true, isMobile: true }
          : { permissions: ["clipboard-read", "clipboard-write"] }),
      });
      p.setDefaultTimeout(8000);
      const errors = [];
      p.on("pageerror", (e) => errors.push(e.message));
      await p.route("**/*", (r) => {
        const u = new URL(r.request().url());
        const f = path.join(base, u.pathname, u.pathname.endsWith("/") ? "index.html" : "");
        return u.origin === "https://studio.test" && fs.existsSync(f) && fs.statSync(f).isFile()
          ? r.fulfill({ path: f })
          : r.abort();
      });
      await p.goto("https://studio.test/", { waitUntil: "networkidle" });
      await p.evaluate(() => document.fonts.ready);
      const btn = p.getByRole("button", { name: "Copy agent prompt", exact: true }).first();
      await btn.waitFor();
      if (!run) await p.screenshot({ path: path.join(__dirname, label + ".png") });
      if (mobile) {
        await p.goto("https://studio.test/#product");
        await p.locator("#product").scrollIntoViewIfNeeded();
        await expect(
          p.frameLocator("#product iframe").getByRole("navigation").first(),
        ).toBeVisible();
        for (const name of ["CLI", "MCP", "App"])
          await p.getByRole("tab", { name, exact: true }).click();
        await p.goto("https://studio.test/bench/");
        await expect(
          p.getByRole("heading", { name: "Trust me, bro bench", exact: true }),
        ).toBeVisible();
      } else {
        await btn.evaluate((b) =>
          b.addEventListener(
            "click",
            () => {
              window.start = performance.now();
              const mo = new MutationObserver(() => {
                if (b.getAttribute("aria-label")?.includes("Copied")) {
                  window.elapsed = performance.now() - window.start;
                  mo.disconnect();
                }
              });
              mo.observe(b, { attributes: true });
            },
            { once: true, capture: true },
          ),
        );
        await btn.click();
        await expect(p.getByRole("button", { name: /Copied. Paste it/ }).first()).toBeVisible();
        const text = await p.evaluate(() => navigator.clipboard.readText());
        if (!text.includes("npx -y skill-studio@latest")) throw Error("missing prompt");
        durations.push(await p.evaluate(() => window.elapsed));
        if (!run && label === "after") {
          await p.goto("https://studio.test/bench/");
          await expect(
            p.getByRole("heading", { name: "Trust me, bro bench", exact: true }),
          ).toBeVisible();
          await p.screenshot({ path: path.join(__dirname, "bench.png") });
        }
      }
      if (errors.length) throw Error(errors.join(", "));
      const overflow = await p.evaluate(
        () => document.documentElement.scrollWidth - window.innerWidth,
      );
      if (overflow > 0) throw Error("horizontal overflow " + overflow);
      await p.close();
    }
    result[label] = durations;
    if (durations.length === 5)
      console.log(label, durations, "median ms", durations.slice().sort((a, b) => a - b)[2]);
  } finally {
    await browser.close();
  }
}
(async () => {
  for (let i = 0; i < 5; i++) {
    const sides = [
      ["before", process.argv[2]],
      ["after", process.argv[3]],
    ];
    for (const [label, location] of i % 2 ? sides.reverse() : sides)
      await test(chromium, label, location);
  }
  await test(webkit, "phone", process.argv[3]);
})().catch((e) => {
  console.error(e);
  process.exitCode = 1;
});
