import { useEffect, useState } from "react";
import { saveUsageNoticeShown, usageNoticeDue } from "../lib/skill-api";
import { invokeErrorMessage } from "../lib/skill-command-error";
import { addToast, dismissToast, showToast } from "../lib/toast";
import { useAppStore } from "../store/appStore";

/** Each showing has its own id: Sonner drops a toast that comes back while it still leaves. */
const NOTICE_ID = "usage-notice-";

/** Tells people who turned telemetry on before it included counts; the backend sends no count
 * until they answer. The notice can wait, so it shows only while no other notice does: it steps
 * aside for a warning, a failure or a result, and comes back after it. `shownIds` are the toasts
 * on screen. */
export function useUsageNotice(shownIds: readonly (string | number)[]) {
  const setTelemetryEnabled = useAppStore((state) => state.setTelemetryEnabled);
  const telemetryChanged = useAppStore((state) => state.telemetryChanged);
  const telemetryRevision = useAppStore((state) => state.telemetryRevision);
  const [due, setDue] = useState(false);

  useEffect(() => {
    let mounted = true;
    usageNoticeDue()
      .then((isDue) => mounted && setDue(isDue))
      .catch(() => undefined);
    return () => {
      mounted = false;
    };
  }, []);

  const isAlone = shownIds.every((id) => String(id).startsWith(NOTICE_ID));
  // A choice made in Settings answers the notice.
  const isShown = due && telemetryRevision === 0 && isAlone;
  useEffect(() => {
    if (!isShown) return;
    const answer = (save: () => Promise<void>) => {
      setDue(false);
      save().catch((err) =>
        addToast({
          type: "error",
          title: "Couldn't save your Telemetry setting",
          message: invokeErrorMessage(err),
        }),
      );
    };
    const id = showToast(`${NOTICE_ID}${Date.now()}`, {
      type: "info",
      title: "Telemetry now has anonymous usage counts",
      message:
        "They say which features you use, which agents you have, and if you used Skill Studio this week. No ID, skill or project names, contents, paths or prompts.",
      duration: Infinity,
      cancel: {
        label: "Turn off",
        onClick: () =>
          answer(async () => {
            await setTelemetryEnabled(false);
            telemetryChanged();
          }),
      },
      action: { label: "Keep on", onClick: () => answer(saveUsageNoticeShown) },
    });
    return () => dismissToast(id);
  }, [isShown, setTelemetryEnabled, telemetryChanged]);
}
