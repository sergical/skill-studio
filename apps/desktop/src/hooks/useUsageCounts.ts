import { useEffect, useRef } from "react";
import { saveUsageNoticeShown, usageNoticeDue } from "../lib/skill-api";
import { invokeErrorMessage } from "../lib/skill-command-error";
import { dismissToast } from "../lib/toast";
import { recordUsageActive } from "../lib/webview-telemetry";
import { useAppStore } from "../store/appStore";

const HOUR_MS = 60 * 60 * 1000;

/** Reports use of the app after a click or a key press, so an app left open does not count.
 * Tells people who turned telemetry on before it included counts; the backend sends no count
 * until they answer. */
export function useUsageCounts() {
  const addToast = useAppStore((state) => state.addToast);
  const setTelemetryEnabled = useAppStore((state) => state.setTelemetryEnabled);
  const telemetryChanged = useAppStore((state) => state.telemetryChanged);

  const telemetryRevision = useAppStore((state) => state.telemetryRevision);
  const noticeId = useRef<string | null>(null);

  // A choice made in Settings answers the notice.
  useEffect(() => {
    if (telemetryRevision > 0 && noticeId.current) dismissToast(noticeId.current);
  }, [telemetryRevision]);

  useEffect(() => {
    let mounted = true;
    const answer = async (save: () => Promise<void>) => {
      try {
        await save();
      } catch (err) {
        addToast({
          type: "error",
          title: "Couldn't save your Telemetry setting",
          message: invokeErrorMessage(err),
        });
      }
    };
    usageNoticeDue()
      .then((due) => {
        if (!mounted || !due) return;
        noticeId.current = addToast({
          type: "info",
          title: "Telemetry now has anonymous usage counts",
          message:
            "They say which features you use, which agents you have, and if you used Skill Studio this week. No ID, skill or project names, contents, paths or prompts.",
          duration: Infinity,
          cancel: {
            label: "Turn off telemetry",
            onClick: () =>
              void answer(async () => {
                await setTelemetryEnabled(false);
                telemetryChanged();
              }),
          },
          action: { label: "Keep on", onClick: () => void answer(saveUsageNoticeShown) },
        });
      })
      .catch(() => undefined);
    return () => {
      mounted = false;
    };
  }, [addToast, setTelemetryEnabled, telemetryChanged]);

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
