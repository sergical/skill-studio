// ============================================================================
// Skill Studio - Toast notifications
// Thin wrapper over sonner, keeping the `addToast({ type, title, message,
// duration, action })` call-site shape every caller already uses. A failure
// says what to do next; what a tool wrote opens on "Details".
// ============================================================================

import { createElement } from "react";

import { Button } from "@skill-studio/ui";
import { toast } from "sonner";

import { ToastMessage } from "../components/ui/ToastMessage";
import { failureAdvice, isToolOutput } from "./failure-advice";

import type { Toast } from "@skill-studio/lib";

/** Long enough to read a message and reach its button. Sonner pauses the time while the pointer
 * is on the toast. */
const SHORT_MS = 4000;
const WITH_ACTION_MS = 6000;
const PROBLEM_MS = 8000;

/** What a toast's width holds in about five lines, so a failure and the result after it fit under
 * the sidebar's places at the smallest window size. */
const MESSAGE_FITS = 120;
/** What a caught value that says nothing reads as (`invokeErrorMessage`). */
const SAYS_NOTHING = "Unknown error";

/** Sonner finds its buttons, and App.css lays out two of them, by these attributes. */
const SECOND_BUTTON = { "data-button": true, "data-cancel": true };

const isProblem = ({ type }: Pick<Toast, "type">) => type === "error" || type === "warning";

function defaultDuration(input: Omit<Toast, "id">): number {
  if (isProblem(input)) return PROBLEM_MS;
  return input.action ? WITH_ACTION_MS : SHORT_MS;
}

/** Sonner's own id type is `string | number`; ours is always a string. */
const newToastId = () => `toast_${Date.now()}_${Math.random().toString(36).substr(2, 9)}`;

export function addToast(input: Omit<Toast, "id">): string {
  return showToast(newToastId(), input);
}

/** Says that work runs behind the page, on screen and to a screen reader. Call the result with
 * the outcome, which takes the place of `title`. */
export function addProgressToast(title: string): (outcome: Omit<Toast, "id">) => void {
  const id = newToastId();
  toast.loading(title, { id });
  return (outcome) => void showToast(id, outcome);
}

/** What a problem's toast shows, and the text its "Details" button opens, if any. */
function problemText({ type, message, details }: Omit<Toast, "id">): [string?, string?] {
  const failed = type === "error";
  if (message && details) return [message, details];
  if (!message || message === SAYS_NOTHING)
    return [
      failed ? "Try again. If it keeps failing, send feedback from Settings." : undefined,
      details,
    ];
  const advice = failureAdvice(message);
  // The backend writes "Could not"; every screen says "Couldn't".
  const text = message.trim().replace(/\bCould not /g, "Couldn't ");
  if (advice) return [advice, text];
  const ownWords = !isToolOutput(text);
  if (ownWords && text.length <= MESSAGE_FITS) return [text];
  const [firstSentence] = text.split(/(?<=[.!?])\s/);
  if (ownWords && firstSentence.length <= MESSAGE_FITS) return [firstSentence, text];
  return [
    failed ? "Try again. If it fails again, Details says why." : "Details says what went wrong.",
    text,
  ];
}

/** Shows a toast under an `id` of the caller's choice. */
export function showToast(id: string, input: Omit<Toast, "id">): string {
  const { type, title, action, cancel } = input;
  const duration = input.duration ?? defaultDuration(input);
  const [message, details] = isProblem(input) ? problemText(input) : [input.message, input.details];
  // A toast that stays needs a way to go away. A choice of two goes away with its answer.
  const closeButton = duration === Infinity && !cancel;
  const text = (shown: string | undefined) =>
    shown ? createElement(ToastMessage, { text: shown }) : undefined;
  const actionButton = action && {
    label: action.label,
    onClick: (event: { preventDefault: () => void }) => {
      if (action.keepsToast) event.preventDefault();
      action.onClick();
    },
  };
  // The toast stays, with the whole text in it, until the person closes it.
  const openDetails = (event: { preventDefault: () => void }) => {
    event.preventDefault();
    toast[type](title, {
      id,
      description: details && createElement(ToastMessage, { text: details, isDetails: true }),
      duration: Infinity,
      closeButton: true,
      action: actionButton,
      cancel: undefined,
    });
  };
  const detailsLabel = "Details";
  // Sonner closes a toast on any press of its second button, so this one is a button of our own.
  const secondButton = cancel
    ? { label: cancel.label, onClick: cancel.onClick }
    : details && actionButton
      ? createElement(Button, { size: "xs", ...SECOND_BUTTON, onClick: openDetails }, detailsLabel)
      : undefined;

  toast[type](title, {
    id,
    description: text(message),
    duration,
    closeButton,
    action: actionButton ?? (details ? { label: detailsLabel, onClick: openDetails } : undefined),
    cancel: secondButton,
  });

  return id;
}

export function dismissToast(id: string): void {
  toast.dismiss(id);
}
