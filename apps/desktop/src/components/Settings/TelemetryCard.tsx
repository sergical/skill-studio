// ============================================================================
// TelemetryCard - Settings' "Telemetry" section: the switch for crash reports,
// operation timings, WebView errors, and screen performance. Off in the registry by default; the
// welcome screen offers it on and writes the user's explicit choice; this
// card lets the user change it later - see the Rust `telemetry_commands` and
// `crates/skill-studio-host/src/telemetry.rs` for what a report can and
// can't carry.
// ============================================================================

import { useLoad } from "../../hooks/useLoad";
import { invokeErrorMessage } from "../../lib/skill-command-error";
import { useAppStore } from "../../store/appStore";
import { SwitchControl } from "../ui/SwitchControl";
import { PageSection } from "../Shell/PageSection";

export function TelemetryCard() {
  const addToast = useAppStore((state) => state.addToast);
  const getTelemetryEnabled = useAppStore((state) => state.getTelemetryEnabled);
  const setTelemetryEnabled = useAppStore((state) => state.setTelemetryEnabled);
  const telemetryChanged = useAppStore((state) => state.telemetryChanged);
  const telemetryRevision = useAppStore((state) => state.telemetryRevision);
  const telemetry = useLoad(`telemetry:${telemetryRevision}`, getTelemetryEnabled, {
    keepPreviousData: true,
    onFailed: (message) =>
      addToast({ type: "error", title: "Couldn't read your Telemetry setting", message }),
  });
  const enabled = telemetry.data ?? false;

  const toggle = async (next: boolean) => {
    const previous = enabled;
    telemetry.setData(next);
    try {
      await setTelemetryEnabled(next);
      telemetryChanged();
    } catch (err) {
      telemetry.setData(previous);
      addToast({
        type: "error",
        title: "Couldn't save your Telemetry setting",
        message: invokeErrorMessage(err),
      });
    }
  };

  return (
    <PageSection
      title="Telemetry"
      meta={
        <SwitchControl
          checked={enabled}
          onCheckedChange={toggle}
          disabled={telemetry.isLoading}
          ariaLabel="Telemetry"
        />
      }
    >
      <p className="m-0 max-w-prose text-small text-pretty text-text-tertiary">
        Sends crash reports, performance timings and anonymous usage counts. Usage counts say which
        features are used, which agents you have, and whether Skill Studio was used this week. They
        have no ID and never include skill names, contents, files, paths, project names or prompts.
        This setting also lets agents send written feedback about Skill Studio through Sentry
        without asking each time.
      </p>
    </PageSection>
  );
}
