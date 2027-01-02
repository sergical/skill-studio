// ============================================================================
// Skill Studio - Site Sentry
// Real-user monitoring for the marketing site. The SDK loads in its own chunk
// after the first render, and only when the build has a DSN. The prerender
// must never import this file.
// ============================================================================

import { countSiteClicks } from "./site-click-counts";
import { SITE_SENTRY_TUNNEL_PATH } from "./site-links";

import type * as Sentry from "@sentry/browser";

export type SiteSentrySdk = Pick<
  typeof Sentry,
  | "init"
  | "logger"
  | "metrics"
  | "captureException"
  | "browserTracingIntegration"
  | "addIntegration"
  | "makeFetchTransport"
>;
export type SiteSentryReplay = Pick<typeof Sentry, "replayIntegration">;

const SITE_REPLAY_OPTIONS = {
  maskAllText: true,
  maskAllInputs: true,
  blockAllMedia: true,
  // The envelope scrub must read the recording text.
  useCompression: false,
};

type SentryTransport = ReturnType<SiteSentrySdk["makeFetchTransport"]>;
type SentryEnvelope = Parameters<SentryTransport["send"]>[0];
type SentryEnvelopeItem = SentryEnvelope[1][number];

export interface SiteSentryEnv {
  dsn: string | undefined;
  release: string;
  branch: string;
  mode: string;
}

// Traffic is a few hundred visits a month, so every page load is traced. That keeps
// Web Vitals complete. Replays are sampled to stay inside the free quota; any session
// that throws an error is always recorded.
const TRACES_SAMPLE_RATE = 1;
const REPLAYS_SESSION_SAMPLE_RATE = 0.1;
const REPLAYS_ON_ERROR_SAMPLE_RATE = 1;

const MAX_EARLY_ERRORS = 20;

// In JSON text: a URL or path, from its first `/`, cut at its first `?` or `#`. No
// prefix is required, so a URL inside quotes, brackets, `url=` or after `\n` is cut too.
// The cut runs to the end of the JSON string or to whitespace, never stops early.
const URL_QUERY_OR_FRAGMENT_IN_JSON = /(\/(?:[^"\s?#\\]|\\.)*)[?#](?:[^"\s\\]|\\.)*/g;

// Sentry works out a city from the connection for each of these that names no location.
// It takes an empty location as "not named" on a replay, so this one has a text.
const USER_WITHOUT_LOCATION = { geo: { region: "not recorded" } };
const ITEMS_WITH_USER = new Set<string>(["event", "transaction", "replay_event"]);

export function siteSentryEnvironment({ branch, mode }: Pick<SiteSentryEnv, "branch" | "mode">) {
  if (branch === "") return mode;
  return branch === "main" ? "production" : "preview";
}

function withoutUrlQueries(json: string): string {
  return json
    .replace(URL_QUERY_OR_FRAGMENT_IN_JSON, "$1")
    .replace(/\/(?:Users|home)\/[^/\s"\\]+/g, "/~")
    .replace(/[A-Za-z]:(?:\\)+Users(?:\\)+[^\\/\s"]+/gi, "~");
}

function scrubEnvelopeItem(item: SentryEnvelopeItem): SentryEnvelopeItem {
  const [header, payload] = item;
  if (payload instanceof Uint8Array) return item;
  if (header.type === "replay_recording") {
    // A replay recording is a string or bytes, and bytes returned above.
    // oxlint-disable-next-line typescript/no-base-to-string -- the envelope item type is a union of every item kind
    const recording = withoutUrlQueries(String(payload));
    const length = new TextEncoder().encode(recording).length;
    // SAFETY: the header and payload keep the replay_recording shape; only the text and its byte length change.
    return [{ ...header, length }, recording] as SentryEnvelopeItem;
  }
  const scrubbed = JSON.parse(withoutUrlQueries(JSON.stringify(payload)));
  if (ITEMS_WITH_USER.has(header.type ?? "")) {
    scrubbed.user = USER_WITHOUT_LOCATION;
  }
  // SAFETY: the payload is the SDK's own JSON; a string replace inside its values keeps the shape,
  // and every kind in ITEMS_WITH_USER has an optional `user`.
  return [header, scrubbed] as SentryEnvelopeItem;
}

// URLs can carry visitor data in the query or the fragment. The SDK's own filter keeps the
// fragment, and Replay sends the full page URL, so every envelope is scrubbed here.
export function scrubSentryEnvelope(envelope: SentryEnvelope): SentryEnvelope {
  const [headers, items] = envelope;
  // SAFETY: the headers are the SDK's own JSON; a string replace inside its values keeps the shape.
  const scrubbedHeaders = JSON.parse(withoutUrlQueries(JSON.stringify(headers))) as typeof headers;
  // SAFETY: each item keeps its own header and payload pairing.
  return [scrubbedHeaders, items.map(scrubEnvelopeItem)] as SentryEnvelope;
}

export function siteSentryInitOptions(env: SiteSentryEnv, sdk: SiteSentrySdk) {
  return {
    dsn: env.dsn,
    // Only the site worker serves the tunnel, so the Vite dev server sends straight to Sentry.
    tunnel: env.mode === "development" ? undefined : SITE_SENTRY_TUNNEL_PATH,
    release: env.release || undefined,
    environment: siteSentryEnvironment(env),
    initialScope: { tags: { surface: "marketing" } },
    sendDefaultPii: false,
    dataCollection: {
      userInfo: false,
      cookies: false,
      httpHeaders: false,
      httpBodies: [],
      urlQueryParams: false,
    },
    transport: (options: Parameters<SiteSentrySdk["makeFetchTransport"]>[0]): SentryTransport => {
      const transport = sdk.makeFetchTransport(options);
      return { ...transport, send: (envelope) => transport.send(scrubSentryEnvelope(envelope)) };
    },
    tracesSampleRate: TRACES_SAMPLE_RATE,
    // The site calls no other origin, so no trace headers go anywhere.
    tracePropagationTargets: [],
    replaysSessionSampleRate: REPLAYS_SESSION_SAMPLE_RATE,
    replaysOnErrorSampleRate: REPLAYS_ON_ERROR_SAMPLE_RATE,
    integrations: [sdk.browserTracingIntegration()],
  };
}

interface EarlyError {
  exception: ErrorEvent["error"];
  mechanism: string;
}

export interface EarlyErrors {
  stop(): EarlyError[];
}

// Errors thrown before the SDK chunk loads would be lost; this keeps them for the SDK.
export function bufferEarlyErrors(
  target: Pick<Window, "addEventListener" | "removeEventListener"> = window,
): EarlyErrors {
  const errors: EarlyError[] = [];
  const keep = (error: EarlyError) => {
    if (errors.length < MAX_EARLY_ERRORS) errors.push(error);
  };
  const onError = (event: ErrorEvent) =>
    keep({
      exception: event.error ?? event.message,
      mechanism: "auto.browser.global_handlers.onerror",
    });
  const onRejection = (event: PromiseRejectionEvent) =>
    keep({
      exception: event.reason,
      mechanism: "auto.browser.global_handlers.onunhandledrejection",
    });
  target.addEventListener("error", onError);
  target.addEventListener("unhandledrejection", onRejection);
  return {
    stop() {
      target.removeEventListener("error", onError);
      target.removeEventListener("unhandledrejection", onRejection);
      return errors.splice(0);
    },
  };
}

function readSiteSentryEnv(): SiteSentryEnv {
  return {
    dsn: import.meta.env.VITE_SENTRY_DSN,
    release: __SITE_RELEASE__,
    branch: __SITE_BRANCH__,
    mode: import.meta.env.MODE,
  };
}

function afterPageLoad(run: () => void) {
  if (document.readyState === "complete") run();
  else window.addEventListener("load", run, { once: true });
}

async function addReplay(sdk: SiteSentrySdk, loadReplay: () => Promise<SiteSentryReplay>) {
  try {
    const replay = await loadReplay();
    sdk.addIntegration(replay.replayIntegration(SITE_REPLAY_OPTIONS));
  } catch {
    // An ad blocker can stop the replay chunk; errors and tracing keep working.
  }
}

export async function startSiteSentry(
  earlyErrors: EarlyErrors,
  env: SiteSentryEnv = readSiteSentryEnv(),
  loadSdk: () => Promise<SiteSentrySdk> = () => import("./site-sentry-sdk"),
  loadReplay: () => Promise<SiteSentryReplay> = () => import("./site-sentry-replay"),
  whenLoaded: (run: () => void) => void = afterPageLoad,
): Promise<void> {
  if (
    !env.dsn?.trim() ||
    navigator.doNotTrack === "1" ||
    ("globalPrivacyControl" in navigator && navigator.globalPrivacyControl === true)
  ) {
    earlyErrors.stop();
    return;
  }
  try {
    const sdk = await loadSdk();
    sdk.init(siteSentryInitOptions(env, sdk));
    for (const { exception, mechanism } of earlyErrors.stop()) {
      sdk.captureException(exception, { mechanism: { type: mechanism, handled: false } });
    }
    countSiteClicks(sdk.metrics);
    whenLoaded(() => {
      sdk.logger.info("Marketing page loaded", { surface: "marketing" });
      // SAFETY: the navigation entry type contains only PerformanceNavigationTiming entries.
      const [navigation] = (performance.getEntriesByType?.("navigation") ??
        []) as PerformanceNavigationTiming[];
      if (navigation?.domContentLoadedEventEnd > 0) {
        sdk.metrics.distribution(
          "skill_studio.site.dom_ready",
          navigation.domContentLoadedEventEnd,
          {
            unit: "millisecond",
            attributes: { surface: "marketing" },
          },
        );
      }
      void addReplay(sdk, loadReplay);
    });
  } catch {
    // Monitoring must never break the page, for example when an ad blocker stops the chunk.
    earlyErrors.stop();
  }
}

// Page setup can throw before the SDK starts; the start still runs, so the buffer sends that error.
export function setUpPageThenStartSiteSentry(
  setUpPage: () => void,
  earlyErrors: EarlyErrors,
  start: (earlyErrors: EarlyErrors) => Promise<void> = startSiteSentry,
): void {
  try {
    setUpPage();
  } finally {
    void start(earlyErrors);
  }
}
