import { writeFileSync } from "node:fs";
import { createRequire } from "node:module";

const require = createRequire(new URL("../../../../../apps/desktop/package.json", import.meta.url));
const Sentry = require("@sentry/react");
const sdkRequire = createRequire(require.resolve("@sentry/react"));
const { SentrySpan } = sdkRequire("@sentry/core");
const browserRequire = createRequire(sdkRequire.resolve("@sentry/browser"));
const utilsRequire = createRequire(browserRequire.resolve("@sentry/browser-utils"));
const op = utilsRequire("@sentry/conventions/op");

const envelopes = [];
Sentry.init({
  dsn: "https://webview@telemetry.invalid/0",
  transport: () => ({
    async send(envelope) {
      envelopes.push(envelope);
      return { statusCode: 200 };
    },
    flush: () => Promise.resolve(true),
  }),
  defaultIntegrations: false,
  integrations: [Sentry.spanStreamingIntegration({ flushOnSegmentEnd: false })],
  tracesSampleRate: 1,
  sendClientReports: false,
  dataCollection: { userInfo: false },
});

// Each op with the origin the SDK's own integration gives it.
const opsAndOrigins = [
  [op.NAVIGATION, "auto.navigation.browser"],
  ["ipc", "manual"],
  [op.UI_LONG_TASK, "auto.ui.browser.metrics"],
  [op.UI_INTERACTION_CLICK, "auto.ui.browser.inp"],
  [op.PAGELOAD, "auto.pageload.browser"],
  [op.UI_LONG_ANIMATION_FRAME, "auto.ui.browser.metrics"],
  [op.UI_INTERACTION_PRESS, "auto.ui.browser.inp"],
  [op.UI_INTERACTION_DRAG, "auto.ui.browser.inp"],
  [op.UI_INTERACTION_HOVER, "auto.ui.browser.inp"],
  [op.UI_WEBVITAL_LCP, "auto.ui.browser.lcp"],
  [op.UI_WEBVITAL_CLS, "auto.ui.browser.cls"],
];
opsAndOrigins.forEach(([op, origin], index) => {
  const span = new SentrySpan({
    sampled: true,
    traceId: "0123456789abcdef0123456789abcdef",
    spanId: `0123456789abcd${index.toString(16).padStart(2, "0")}`,
    parentSpanId: "fedcba9876543210",
    name: op === "ipc" ? "scan_skills" : "view.home",
    op,
    startTimestamp: 1700000000 + index,
    attributes: {
      "sentry.segment.name": "view.home",
      "sentry.origin": origin,
    },
  });
  if (index === 3) span.setAttribute("browser.web_vital.inp.value", 100);
  span.end(1700000000.1 + index);
});
await Sentry.close();
const [envelope] = envelopes;
if (envelopes.length !== 1 || envelope[1][0][1].items.length !== opsAndOrigins.length) {
  throw new Error("Expected one envelope with all desktop spans");
}
// Keep the fixture reproducible across runs with the same SDK.
envelope[0].sent_at = "2023-11-14T22:14:00.000Z";
writeFileSync(new URL("sdk11-spans.json", import.meta.url), `${JSON.stringify(envelope, null, 2)}\n`);
