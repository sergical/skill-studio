import { useEffect } from "react";
import { recordUsageActive, saveUsageNoticeShown, usageNoticeDue } from "../lib/skill-api";
import { invokeErrorMessage } from "../lib/skill-command-error";
import { useAppStore } from "../store/appStore";

const RECHECK_MS = 60 * 60 * 1000;

/** Reports use of the app after a click or a key press, so an app left open does not count.
 * Tells people who turned telemetry on before it included counts; the backend sends no count
 * until they answer. */
export function useUsageCounts() {
  const addToast = useAppStore((state) => state.addToast);
  const setTelemetryEnabled = useAppStore((state) => state.setTelemetryEnabled);
  const telemetryChanged = useAppStore((state) => state.telemetryChanged);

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
        addToast({
          type: "info",
          title: "Telemetry now includes anonymous usage counts",
          message:
            "They say which features are used, which agents you have, and whether Skill Studio was used this week. No ID, skill or project names, contents, paths or prompts.",
          duration: Infinity,
          cancel: {
            label: "Turn off",
            onClick: () =>
              void answer(async () => {
                await setTelemetryEnabled(false);
                telemetryChanged();
              }),
          },
          action: { label: "OK", onClick: () => void answer(saveUsageNoticeShown) },
        });
      })
      .catch(() => undefined);
    return () => {
      mounted = false;
    };
  }, [addToast, setTelemetryEnabled, telemetryChanged]);

  useEffect(() => {
    let checkedAt = -Infinity;
    const onInput = () => {
      if (performance.now() - checkedAt < RECHECK_MS) return;
      const previous = checkedAt;
      checkedAt = performance.now();
      recordUsageActive()
        .then((told) => {
          if (!told) checkedAt = previous;
        })
        .catch(() => undefined);
    };
    window.addEventListener("pointerdown", onInput, { capture: true, passive: true });
    window.addEventListener("keydown", onInput, { capture: true, passive: true });
    return () => {
      window.removeEventListener("pointerdown", onInput, { capture: true });
      window.removeEventListener("keydown", onInput, { capture: true });
    };
  }, []);
}
