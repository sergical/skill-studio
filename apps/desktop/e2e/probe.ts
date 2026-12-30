// TEMPORARY PROBE for issues #1176 and #1155. Never merge.
import type { Page, TestInfo } from "@playwright/test";
import type {} from "../src/lib/probe";

/** Records pointer, key, focus and scroll events with their targets in `window.__probe`. */
export async function recordEvents(page: Page): Promise<void> {
  await page.addInitScript(() => {
    const log: string[] = [];
    window.__probe = log;
    const desc = (node: EventTarget | null): string => {
      if (!(node instanceof Element)) return node === window ? "window" : "other";
      const bits = [node.tagName.toLowerCase()];
      for (const name of [
        "role",
        "aria-label",
        "data-sonner-toast",
        "data-slot",
        "aria-rowindex",
      ]) {
        const value = node.getAttribute(name);
        if (value !== null) bits.push(`${name}=${value}`);
      }
      const text = (node.textContent ?? "").trim().slice(0, 30);
      if (text) bits.push(`"${text}"`);
      if (!node.isConnected) bits.push("DETACHED");
      return bits.join(" ");
    };
    const stamp = () => Math.round(performance.now());
    const popups = () =>
      [
        ...document.querySelectorAll(
          "[role=tooltip],[role=dialog],[role=alertdialog],[role=menu],[role=listbox],[data-sonner-toast]",
        ),
      ]
        .map((el) => el.getAttribute("role") ?? "toast")
        .join(",");
    for (const type of ["pointerdown", "mousedown", "pointerup", "mouseup", "click"]) {
      window.addEventListener(
        type,
        (e) => {
          if (!(e instanceof MouseEvent)) return;
          log.push(
            `${stamp()} ${type} target=[${desc(e.target)}] at=${e.clientX},${e.clientY} top=[${desc(document.elementFromPoint(e.clientX, e.clientY))}] popups=${popups()}`,
          );
        },
        true,
      );
    }
    let lastMove = "";
    window.addEventListener(
      "mousemove",
      (event) => {
        const line = `mousemove target=[${desc(event.target)}] at=${event.clientX},${event.clientY}`;
        if (line !== lastMove) log.push(`${stamp()} ${line}`);
        lastMove = line;
      },
      true,
    );
    for (const type of ["keydown", "keyup"]) {
      window.addEventListener(
        type,
        (e) => {
          if (!(e instanceof KeyboardEvent)) return;
          log.push(
            `${stamp()} ${type}(capture) key=${e.key} target=[${desc(e.target)}] active=[${desc(document.activeElement)}] hasFocus=${document.hasFocus()} prevented=${e.defaultPrevented} trusted=${e.isTrusted} popups=${popups()}`,
          );
        },
        true,
      );
      // Registered before the app's own window listeners, so it sees what they will see.
      window.addEventListener(type, (e) => {
        if (!(e instanceof KeyboardEvent)) return;
        log.push(
          `${stamp()} ${type}(bubble at window) key=${e.key} prevented=${e.defaultPrevented}`,
        );
      });
    }
    for (const type of ["focusin", "focusout"]) {
      window.addEventListener(
        type,
        (event) => log.push(`${stamp()} ${type} target=[${desc(event.target)}]`),
        true,
      );
    }
    window.addEventListener(
      "scroll",
      (event) => {
        const target = event.target;
        const top = target instanceof Element ? target.scrollTop : window.scrollY;
        log.push(
          `${stamp()} scroll target=[${target instanceof Element ? target.tagName : "document"}] top=${Math.round(top)}`,
        );
      },
      true,
    );
    window.addEventListener("blur", () => log.push(`${stamp()} window blur`));
    window.addEventListener("focus", () => log.push(`${stamp()} window focus`));
  });
}

/** Keeps the event log of a failed test next to its trace. */
export async function keepEvents(page: Page, testInfo: TestInfo): Promise<void> {
  if (testInfo.status === testInfo.expectedStatus) return;
  const log = await page
    .evaluate(() => window.__probe ?? [])
    .catch((error) => [`could not read the log: ${String(error)}`]);
  await testInfo.attach("probe-events", {
    body: log.slice(-400).join("\n"),
    contentType: "text/plain",
  });
}
