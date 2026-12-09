// ============================================================================
// TelemetryCard - Settings' "Telemetry" section: the switch for crash reports,
// operation timings, WebView errors, and screen performance. Off in the registry by default; the
// welcome screen offers it on and writes the user's explicit choice; this
// card lets the user change it later - see the Rust `telemetry_commands` and
// `crates/skill-studio-host/src/telemetry.rs` for what a report can and
// can't carry.
// ============================================================================

import { useState } from "react";
import { Button, Input, Textarea } from "@skill-studio/ui";
import { useLoad } from "../../hooks/useLoad";
import { invokeErrorMessage } from "../../lib/skill-command-error";
import { useAppStore } from "../../store/appStore";
import { SelectControl } from "../ui/SelectControl";
import { SwitchControl } from "../ui/SwitchControl";
import { PageSection } from "../Shell/PageSection";

const KINDS = [
  { value: "missing", label: "Missing" },
  { value: "broken", label: "Broken" },
  { value: "confusing", label: "Confusing" },
  { value: "idea", label: "Idea" },
];

const IMPACTS = [
  { value: "blocked", label: "Blocked" },
  { value: "worked_around", label: "Worked around" },
  { value: "friction", label: "Friction" },
];

export function TelemetryCard() {
  const addToast = useAppStore((state) => state.addToast);
  const getTelemetryEnabled = useAppStore((state) => state.getTelemetryEnabled);
  const setTelemetryEnabled = useAppStore((state) => state.setTelemetryEnabled);
  const feedbackAvailable = useAppStore((state) => state.feedbackAvailable);
  const telemetry = useLoad("telemetry", getTelemetryEnabled, {
    onFailed: (message) =>
      addToast({ type: "error", title: "Couldn't read your Telemetry setting", message }),
  });
  const feedback = useLoad("feedback-available", feedbackAvailable, {
    onFailed: (message) => addToast({ type: "error", title: "Couldn't check feedback", message }),
  });
  const enabled = telemetry.data ?? false;
  const canSendFeedback = feedback.data ?? false;

  const toggle = async (next: boolean) => {
    const previous = enabled;
    telemetry.setData(next);
    try {
      await setTelemetryEnabled(next);
      feedback.reload();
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
      <div className="flex flex-col gap-3">
        <p className="m-0 max-w-prose text-small text-pretty text-text-tertiary">
          Sends crash and error locations in Skill Studio's own code, how long each action took, and
          how fast each screen responds. Skill names, files, paths and the machine name are removed
          before it leaves this Mac.
        </p>
        {!telemetry.isLoading &&
          !feedback.isLoading &&
          (canSendFeedback ? (
            <FeedbackForm />
          ) : enabled ? (
            <p className="m-0 text-small text-text-tertiary">
              Feedback is not available in this build.
            </p>
          ) : (
            <p className="m-0 text-small text-text-tertiary">Turn telemetry on to send feedback.</p>
          ))}
      </div>
    </PageSection>
  );
}

function FeedbackForm() {
  const addToast = useAppStore((state) => state.addToast);
  const sendFeedback = useAppStore((state) => state.sendFeedback);
  const [open, setOpen] = useState(false);
  const [task, setTask] = useState("");
  const [kind, setKind] = useState("");
  const [impact, setImpact] = useState("");
  const [description, setDescription] = useState("");
  const [tool, setTool] = useState("");
  const [sending, setSending] = useState(false);

  const submit = () => {
    if (sending) return;
    setSending(true);
    void sendFeedback({
      task,
      kind,
      impact,
      description,
      tool: tool.trim() || undefined,
    })
      .then(() => {
        addToast({ type: "success", title: "Feedback sent" });
        setOpen(false);
        setTask("");
        setKind("");
        setImpact("");
        setDescription("");
        setTool("");
      })
      .catch((err) => {
        addToast({
          type: "error",
          title: "Couldn't send feedback",
          message: invokeErrorMessage(err),
        });
      })
      .finally(() => setSending(false));
  };

  if (!open) {
    return (
      <Button variant="outline" size="sm" onClick={() => setOpen(true)}>
        Send feedback
      </Button>
    );
  }

  return (
    <form
      className="flex max-w-prose flex-col gap-3"
      onSubmit={(event) => {
        event.preventDefault();
        submit();
      }}
      onKeyDown={(event) => {
        if (event.key === "Escape" && !sending) {
          event.preventDefault();
          setOpen(false);
        }
      }}
    >
      <label className="flex flex-col gap-1 text-small text-text-secondary">
        What you were doing
        <Input
          autoFocus
          disabled={sending}
          value={task}
          maxLength={200}
          onChange={(event) => setTask(event.target.value)}
        />
      </label>
      <div className="flex flex-col gap-1 text-small text-text-secondary">
        Kind
        <SelectControl
          ariaLabel="Kind"
          placeholder="Choose"
          disabled={sending}
          value={kind}
          onValueChange={setKind}
          items={KINDS}
        />
      </div>
      <div className="flex flex-col gap-1 text-small text-text-secondary">
        Impact
        <SelectControl
          ariaLabel="Impact"
          placeholder="Choose"
          disabled={sending}
          value={impact}
          onValueChange={setImpact}
          items={IMPACTS}
        />
      </div>
      <label className="flex flex-col gap-1 text-small text-text-secondary">
        What happened
        <Textarea
          disabled={sending}
          value={description}
          maxLength={4096}
          onChange={(event) => setDescription(event.target.value)}
        />
      </label>
      <label className="flex flex-col gap-1 text-small text-text-secondary">
        Tool, if there is one
        <Input
          disabled={sending}
          value={tool}
          maxLength={64}
          onChange={(event) => setTool(event.target.value)}
        />
      </label>
      <div className="flex gap-2">
        <Button
          type="submit"
          size="sm"
          busy={sending}
          disabled={sending || !task.trim() || !kind || !impact || !description.trim()}
        >
          Send feedback
        </Button>
        <Button
          type="button"
          variant="outline"
          size="sm"
          disabled={sending}
          onClick={() => setOpen(false)}
        >
          Cancel
        </Button>
      </div>
    </form>
  );
}
