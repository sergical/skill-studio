// ============================================================================
// ui-probe - times one user action inside the page, from the input event to
// the first painted frame that shows its outcome.
//
// Playwright's own waits poll at 100 to 1000 ms steps, too coarse to time a
// click. The probe checks a small outcome function on every animation frame
// instead, then the caller confirms the same outcome with the role and name
// locators the e2e specs use, and that both point at the same element.
// ============================================================================

import { expect } from "@playwright/test";
import type { BrowserContext, Locator, Page } from "@playwright/test";

/** What an outcome gets besides the page: a name, a list of names, or nothing. */
export type OutcomeArg = string | string[] | null;

/** Finds the outcome in the page, or returns null while it is not there yet. Runs in the page
 * on every animation frame, so it is sent as source text: it may use only its arguments. */
export type Outcome<A extends OutcomeArg> = (doc: Document, arg: A) => Element | null;

export interface Sample {
  ms: number;
  /** False when the page still had long frames 5 s after the last action, so this one started
   * on a busy page. */
  settled: boolean;
  /** Long tasks (50 ms or more) that overlap the action; null where the browser has no Long Tasks API. */
  longTasks: number | null;
  longTaskMs: number | null;
  /** Frames 50 ms or longer during the action, from animation-frame gaps; every browser has this. */
  longFrames: number;
  longestFrameMs: number;
}

interface Measured {
  start: number;
  end: number;
}

interface Probe {
  /** Post-paint time of the first frame that showed the boot outcome, from navigation start. */
  boot: Promise<number> | null;
  matched: Element | null;
  arm(done: Outcome<OutcomeArg>, arg: OutcomeArg): void;
  result(): Promise<Measured>;
  quiet(): Promise<boolean>;
  window(start: number, end: number): Omit<Sample, "ms" | "settled">;
}

declare global {
  interface Window {
    __perfUi?: Probe;
    /** The next outcome to arm, put here by a script tag. */
    __perfUiOutcome?: Outcome<OutcomeArg>;
  }
}

/** Runs in the page before any app script. Keeps a ring of frame times, the long tasks, and
 * the trusted input events, so each measure can read the window it needs. */
function installProbe(boot: { done: Outcome<OutcomeArg>; arg: OutcomeArg } | null): void {
  const longMs = 50;
  const frames: number[] = [];
  const tasks: { start: number; duration: number }[] = [];
  const inputs: number[] = [];
  let observer: PerformanceObserver | null = null;
  if (PerformanceObserver.supportedEntryTypes.includes("longtask")) {
    observer = new PerformanceObserver((list) => {
      for (const entry of list.getEntries())
        tasks.push({ start: entry.startTime, duration: entry.duration });
    });
    observer.observe({ type: "longtask", buffered: true });
  }
  const tick = (time: number) => {
    frames.push(time);
    if (frames.length > 20_000) frames.splice(0, 10_000);
    requestAnimationFrame(tick);
  };
  requestAnimationFrame(tick);
  for (const type of ["pointerdown", "keydown", "input"]) {
    addEventListener(
      type,
      (event) => {
        if (event.isTrusted) inputs.push(event.timeStamp);
      },
      { capture: true },
    );
  }

  /** Resolves with the post-paint time of the first frame whose DOM satisfies `done`. A message
   * posted from an animation frame callback runs after that frame paints. */
  const firstFrame = (done: Outcome<OutcomeArg>, arg: OutcomeArg) =>
    new Promise<number>((resolve) => {
      const check = () => {
        let found: Element | null = null;
        try {
          found = done(document, arg);
        } catch {
          found = null;
        }
        if (!found) {
          requestAnimationFrame(check);
          return;
        }
        probe.matched = found;
        const channel = new MessageChannel();
        channel.port1.onmessage = () => resolve(performance.now());
        channel.port2.postMessage(0);
      };
      requestAnimationFrame(check);
    });

  let armedAt = 0;
  let pending: Promise<number> | null = null;
  const probe: Probe = {
    boot: boot ? firstFrame(boot.done, boot.arg) : null,
    matched: null,
    arm(done, arg) {
      if (done(document, arg))
        throw new Error("perf probe: the outcome is on screen before the action");
      armedAt = performance.now();
      probe.matched = null;
      pending = firstFrame(done, arg);
    },
    async result() {
      if (!pending) throw new Error("perf probe: result() before arm()");
      const end = await Promise.race([
        pending,
        new Promise<never>((_, reject) => {
          setTimeout(
            () => reject(new Error("perf probe: the outcome did not show within 15 s")),
            15_000,
          );
        }),
      ]);
      const start = inputs.find((time) => time >= armedAt);
      if (start === undefined) throw new Error("perf probe: no trusted input after arm()");
      return { start, end };
    },
    quiet() {
      // Resolves once the last 300 ms had no frame of 50 ms or longer, or false after 5 s.
      const since = performance.now();
      return new Promise((resolve) => {
        const check = () => {
          const now = performance.now();
          const recent = frames.filter((time) => time >= now - 300);
          const calm =
            now - since >= 300 &&
            recent.length > 2 &&
            recent.every((time, i) => i === 0 || time - recent[i - 1] < longMs);
          if (calm) resolve(true);
          else if (now - since > 5000) resolve(false);
          else requestAnimationFrame(check);
        };
        requestAnimationFrame(check);
      });
    },
    window(start, end) {
      if (observer)
        for (const entry of observer.takeRecords())
          tasks.push({ start: entry.startTime, duration: entry.duration });
      const overlapping = tasks.filter(
        (task) => task.start < end && task.start + task.duration > start,
      );
      const gaps: number[] = [];
      for (let i = 1; i < frames.length; i++) {
        if (frames[i] > start && frames[i - 1] < end) gaps.push(frames[i] - frames[i - 1]);
      }
      const long = gaps.filter((gap) => gap >= longMs);
      return {
        longTasks: observer ? overlapping.length : null,
        longTaskMs: observer
          ? Math.round(overlapping.reduce((sum, task) => sum + task.duration, 0))
          : null,
        longFrames: long.length,
        longestFrameMs: Math.round(Math.max(0, ...gaps)),
      };
    },
  };
  window.__perfUi = probe;
}

/** Installs the probe in every page of `context`. With `boot`, it also times the first frame
 * that shows that outcome, from navigation start. */
export async function installUiProbe<A extends OutcomeArg>(
  context: BrowserContext,
  boot?: { outcome: Outcome<A>; arg: A },
): Promise<void> {
  const bootArg = boot
    ? `{ done: ${boot.outcome.toString()}, arg: ${JSON.stringify(boot.arg)} }`
    : "null";
  await context.addInitScript({ content: `(${installProbe.toString()})(${bootArg})` });
}

/** Waits until the page had no long frame for 300 ms, so the last action's work does not count
 * toward the next one. Gives up after 5 s and says so. */
function settle(page: Page): Promise<boolean> {
  return page.evaluate(() => window.__perfUi?.quiet() ?? false);
}

/** The long tasks and frames between two page times. */
function blockingBetween(
  page: Page,
  start: number,
  end: number,
): Promise<Omit<Sample, "ms" | "settled">> {
  return page.evaluate(
    ([from, to]) => {
      const probe = window.__perfUi;
      if (!probe) throw new Error("perf probe: not installed");
      return probe.window(from, to);
    },
    [start, end] as const,
  );
}

/** The boot outcome's paint time from navigation start, and the long frames and tasks before it. */
export async function bootSample(page: Page, confirm: Locator): Promise<Sample> {
  const end = await page.evaluate(() => {
    const boot = window.__perfUi?.boot;
    if (!boot) throw new Error("perf probe: installed without a boot outcome");
    return boot;
  });
  await confirmSame(confirm);
  return { ms: Math.round(end), settled: true, ...(await blockingBetween(page, 0, end)) };
}

/** Times `act`: from its first trusted pointer, key or input event to the first frame that paints
 * `outcome`. `confirm` is the e2e locator for the same outcome; it must be visible and be,
 * contain or sit inside the element `outcome` found. */
export async function measure<A extends OutcomeArg>(
  page: Page,
  timed: { outcome: Outcome<A>; arg: A; confirm: Locator },
  act: () => Promise<void>,
): Promise<Sample> {
  const settled = await settle(page);
  // The outcome goes in as page source, so the page can call it on every frame.
  await page.addScriptTag({ content: `window.__perfUiOutcome = ${timed.outcome.toString()};` });
  await page.evaluate((arg) => {
    const probe = window.__perfUi;
    const done = window.__perfUiOutcome;
    if (!probe || !done) throw new Error("perf probe: not installed");
    probe.arm(done, arg);
  }, timed.arg);
  await act();
  const { start, end } = await page.evaluate(() => {
    const probe = window.__perfUi;
    if (!probe) throw new Error("perf probe: not installed");
    return probe.result();
  });
  await confirmSame(timed.confirm);
  return {
    ms: Math.round(end - start),
    settled,
    ...(await blockingBetween(page, start, end)),
  };
}

async function confirmSame(confirm: Locator): Promise<void> {
  await expect(confirm).toBeVisible();
  const same = await confirm.evaluate((element) => {
    const matched = window.__perfUi?.matched;
    return (
      !!matched && (matched === element || matched.contains(element) || element.contains(matched))
    );
  });
  expect(same, "the timed outcome is the element the e2e locator finds").toBe(true);
}
