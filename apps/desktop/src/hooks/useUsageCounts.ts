import { useEffect } from "react";
import { recordUsageActive } from "../lib/webview-telemetry";

const HOUR_MS = 60 * 60 * 1000;

/** Reports use of the app after a click or a key press, so an app left open does not count. */
export function useUsageCounts() {
  useEffect(() => {
    let checkedHour = -1;
    const onInput = () => {
      // Once in each hour of the clock: a new week starts with a new hour.
      const hour = Math.floor(Date.now() / HOUR_MS);
      if (hour === checkedHour) return;
      checkedHour = hour;
      void recordUsageActive().catch(() => undefined);
    };
    window.addEventListener("pointerdown", onInput, { capture: true, passive: true });
    window.addEventListener("keydown", onInput, { capture: true, passive: true });
    return () => {
      window.removeEventListener("pointerdown", onInput, { capture: true });
      window.removeEventListener("keydown", onInput, { capture: true });
    };
  }, []);
}
