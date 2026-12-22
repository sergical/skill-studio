import { useState } from "react";
import { Button, Textarea } from "@skill-studio/ui";
import { useLoad } from "../../hooks/useLoad";
import { invokeErrorMessage } from "../../lib/skill-command-error";
import { useAppStore } from "../../store/appStore";
import { PageSection } from "../Shell/PageSection";

function revealForm(form: HTMLFormElement | null) {
  form?.scrollIntoView({ block: "nearest" });
}

export function FeedbackSection() {
  const addToast = useAppStore((state) => state.addToast);
  const feedbackAvailable = useAppStore((state) => state.feedbackAvailable);
  const sendFeedback = useAppStore((state) => state.sendFeedback);
  const available = useLoad("feedback-available", feedbackAvailable, {
    onFailed: (message) => addToast({ type: "error", title: "Couldn't check feedback", message }),
  });
  const [state, setState] = useState<"idle" | "writing" | "sending" | "closed">("idle");
  const [message, setMessage] = useState("");
  const sending = state === "sending";
  const open = state === "writing" || sending;

  async function submit() {
    if (sending || !message.trim()) return;
    setState("sending");
    try {
      await sendFeedback(message.trim());
      setMessage("");
      setState("closed");
      addToast({ type: "success", title: "Feedback sent" });
    } catch (error) {
      setState("writing");
      addToast({
        type: "error",
        title: "Couldn't send feedback",
        message: invokeErrorMessage(error),
      });
    }
  }

  return (
    <PageSection
      title="Feedback"
      meta={
        available.data &&
        !open && (
          <Button
            variant="outline"
            size="sm"
            autoFocus={state === "closed"}
            onClick={() => setState("writing")}
          >
            Write feedback
          </Button>
        )
      }
    >
      <p id="feedback-help" className="m-0 max-w-prose text-small text-pretty text-text-tertiary">
        {available.isLoading || available.data
          ? "Your message goes to the Skill Studio team through Sentry. Leave out private details."
          : "Feedback is unavailable on this Mac."}
      </p>
      {open && (
        <form
          ref={revealForm}
          className="mt-3 flex scroll-mb-4 flex-col gap-3"
          onSubmit={(event) => {
            event.preventDefault();
            void submit();
          }}
          onKeyDown={(event) => {
            if (event.key === "Escape" && !sending && !event.nativeEvent.isComposing) {
              event.preventDefault();
              setState("closed");
            }
          }}
        >
          <Textarea
            autoFocus
            aria-label="Your feedback"
            aria-describedby="feedback-help"
            placeholder="What would you like us to know?"
            className="max-h-64 min-h-24 text-body"
            disabled={sending}
            value={message}
            maxLength={4096}
            onChange={(event) => setMessage(event.target.value)}
          />
          <div className="flex gap-2">
            <Button type="submit" size="sm" busy={sending} disabled={!message.trim()}>
              Send
            </Button>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              disabled={sending}
              onClick={() => setState("closed")}
            >
              Cancel
            </Button>
          </div>
        </form>
      )}
    </PageSection>
  );
}
